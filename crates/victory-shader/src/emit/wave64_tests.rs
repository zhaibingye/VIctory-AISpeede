//! A console wave64 compute program on a host of 32-lane waves: a wave reduction inside a
//! per-lane branch, with that branch taken wave-wide ([`crate::structure::structure_wide`])
//! so that the two host waves can exchange their halves inside it. Lowered, validated by
//! `dxil.dll` when present, and run on the host GPU when it takes waves of 32.

use std::collections::HashSet;

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// 64 threads in one console wave. Each thread t holds the bit `1 << (t >> 1)`; the threads
/// below s0 (a root constant) OR theirs over the wave inside `if (t < s0) { ... }` and store
/// the result to dword 0 of the raw UAV.
/// `skip`: the branch past the body when no thread is below s0: `s_cbranch_execz`, or
/// `s_cbranch_scc0` on the SCC `s_and_saveexec` sets ("some lane is left").
fn program(skip: u32) -> NativeProgram {
    let mut words = vec![
        0x7E0A_0281, // v_mov_b32 v5, 1
        0x2C0C_0081, // v_lshrrev_b32 v6, 1, v0
        0x340E_0B06, // v_lshlrev_b32 v7, v6, v5
        0x7D88_0000, // v_cmp_gt_u32 vcc, s0, v0
        0xBE8C_246A, // s_and_saveexec_b64 s[12:13], vcc
        skip | 23,   // the branch to the restore of EXEC
    ];
    words.extend_from_slice(&super::wave::WAVE_OR_V7_TO_S7);
    words.extend_from_slice(&[
        0x7E00_0207, // v_mov_b32 v0, s7
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
        0xBEFE_040C, // s_mov_b64 exec, s[12:13]
    ]);
    native(&words)
}

/// A wave64 compute program of 64 threads (one console wave; the thread index in v0) with 4
/// root constants in s0..s3 and a raw UAV's descriptor in s[8:11], then `body`.
fn native(body: &[u32]) -> NativeProgram {
    native_of(body, true, 64)
}

/// The same for a console of 32-lane waves when `wave64` is not set, with `threads` threads.
fn native_of(body: &[u32], wave64: bool, threads: u32) -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
    ];
    words.extend_from_slice(body);
    words.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 16,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1, // 5 user SGPRs: s0..s4
            threads: [threads, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// A non-spill use of v2 makes both lane operations survive recognition of
/// parked SGPRs. Compare every lane's independent write and read result.
fn check_lane_transfer(under_exec: bool) {
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    const DATA: u32 = 0x1234_5678;
    let mut failures = Vec::new();
    let mut ran = 0;
    for wave in [32, 64] {
        let wave64 = wave == 64;
        let mut body = vec![0x7E04_0300]; // v_mov_b32 v2, v0 (the lane number)
        if under_exec {
            body.extend([
                0x7D8A_0000, // v_cmp_ne_u32 vcc, s0, v0; selected lane has EXEC clear
                if wave64 { 0xBE8C_246A } else { 0xBE8C_3C6A }, // s_and_saveexec s12, vcc
            ]);
        }
        body.extend([
            0xD761_0002, 0x0000_0001, // v_writelane_b32 v2, s1, s0
            0xD760_0006, 0x0000_0100, // v_readlane_b32 s6, v0, s0 (independent of the write)
        ]);
        if under_exec {
            body.push(if wave64 { 0xBEFE_040C } else { 0xBEFE_030C }); // s_mov exec, s12
        }
        body.extend([
            0x7E08_0206,             // v_mov_b32 v4, s6
            0x340A_0083,             // v_lshlrev_b32 v5, 3, v0
            0xE070_1000, 0x8002_0205, // buffer_store_dword v2, v5, s[8:11], 0 offen
            0xE070_1004, 0x8002_0405, // buffer_store_dword v4, v5, s[8:11], 0 offen offset:4
        ]);
        let native = native_of(&body, wave64, wave);
        let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
        // Force the Wave64 case through two physical waves so both logical
        // halves can be checked on NVIDIA and SM 6.6 WARP.
        let shader = lowered_on(&native, &p, &HashSet::new(), 32).expect("lower lane transfer");
        if let Some(path) = validator::Validator::default_path() {
            validator::Validator::load(Some(&path)).unwrap().validate(&mut shader.dxil.clone()).unwrap();
        }
        let selectors = if under_exec { [1, wave - 1, wave / 2 + 1, 3] } else { [1, wave + 1, wave - 1, u32::MAX] };
        for (device, warp) in [("hardware", false), ("WARP", true)] {
            let Ok(host) = Host::new(warp) else { continue };
            use windows::Win32::Graphics::Direct3D12::*;
            let mut wave_ops = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
            // SAFETY: OPTIONS1 is the required layout for this feature query.
            unsafe {
                host.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1,
                    (&raw mut wave_ops).cast(), size_of_val(&wave_ops) as u32).unwrap();
            }
            if !wave_ops.WaveOps.as_bool() || !(wave_ops.WaveLaneCountMin..=wave_ops.WaveLaneCountMax).contains(&32) {
                eprintln!("{device}: no physical 32-lane waves; skipped");
                continue;
            }
            let (root, pso) = host.compute_pipeline(&shader)
                .unwrap_or_else(|e| panic!("{device} wave{wave} lane transfer pipeline: {e}"));
            for index in selectors {
                let mut ud = vec![0; shader.user_data_dwords().max(1) as usize];
                for arg in &shader.user_data {
                    ud[arg.index as usize] = match (arg.root, arg.dword) {
                        (RootType::Constants, 0) => index,
                        (RootType::Constants, 1) => DATA,
                        _ => 0,
                    };
                }
                let out = host.dispatch(&root, &pso, &Dispatch {
                    roots: vec![(0, Root::Constants(ud))], views: &[View::RawUav(2 * wave)], samplers: &[], groups: [1, 1, 1],
                }).unwrap();
                let lane = index & (wave - 1);
                let wrong = out[0].chunks_exact(2).enumerate().find(|(i, row)| {
                    let expected_write = if *i as u32 == lane { DATA } else { *i as u32 };
                    *row != [expected_write, lane]
                });
                if let Some((i, row)) = wrong {
                    failures.push(format!("{device} wave{wave}, index {index:#x}: lane {i} got {row:x?}; selected {lane}"));
                }
                ran += 1;
            }
        }
    }
    assert!(ran > 0, "no SM 6.6 device available");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn lane_transfer_wraps_the_selector_at_the_console_wave_width() {
    check_lane_transfer(false);
}

#[test]
fn lane_transfer_ignores_exec_for_the_selected_lane() {
    check_lane_transfer(true);
}

#[test]
fn bpermute_keeps_wave64_halves_independent() {
    // RDNA 2 ISA §10.4.4: the gather indexes only a 32-lane half,
    // even when the shader's execution mask and thread count are Wave64.
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for wave in [32, 64] {
        let native = native_of(&[
            0x7e04_0200, // v_mov_b32 v2, s0 (index in bytes)
            0xdacc_0004, 0x0300_0002, // ds_bpermute_b32 v3, v2, v0 offset:4
            0x340a_0082, // v_lshlrev_b32 v5, 2, v0
            0xe070_1000, 0x8002_0305, // buffer_store_dword v3, v5, s[8:11], 0 offen
        ], wave == 64, wave);
        let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
        for physical in [32, 64] {
            let shader = lowered_on(&native, &p, &HashSet::new(), physical)
                .unwrap_or_else(|e| panic!("guest Wave{wave} on a Wave{physical}-capable host: {e:?}"));
            if let Some(path) = validator::Validator::default_path() {
                validator::Validator::load(Some(&path)).unwrap().validate(&mut shader.dxil.clone()).unwrap();
            }
            if wave == 32 && physical == 64 {
                // The preceding case already executes this guest's Wave32 DXIL.
                continue;
            }
            for (device, warp) in [("hardware", false), ("WARP", true)] {
                let Ok(host) = Host::new(warp) else { continue };
                use windows::Win32::Graphics::Direct3D12::*;
                let mut caps = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
                // SAFETY: OPTIONS1 uses this structure's layout.
                unsafe {
                    host.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1,
                        (&raw mut caps).cast(), size_of_val(&caps) as u32).unwrap();
                }
                if !caps.WaveOps.as_bool() || !(caps.WaveLaneCountMin..=caps.WaveLaneCountMax).contains(&physical) {
                    eprintln!("{device}: no physical Wave{physical}; DXIL validation only");
                    continue;
                }
                let (root, pso) = host.compute_pipeline(&shader).unwrap();
                for address in [0u32, 3, 120, 124, 128, u32::MAX] {
                    let mut ud = vec![0; shader.user_data_dwords().max(1) as usize];
                    for arg in &shader.user_data {
                        if arg.root == RootType::Constants && arg.dword == 0 {
                            ud[arg.index as usize] = address;
                        }
                    }
                    let out = host.dispatch(&root, &pso, &Dispatch {
                        roots: vec![(0, Root::Constants(ud))], views: &[View::RawUav(wave)], samplers: &[], groups: [1, 1, 1],
                    }).unwrap();
                    for (lane, &got) in out[0].iter().enumerate() {
                        let expected = (lane as u32 / 32) * 32 + address.wrapping_add(4) / 4 % 32;
                        assert_eq!(got, expected, "{device} guest Wave{wave}/physical Wave{physical}, address {address}, lane {lane}");
                    }
                    ran += 1;
                }
            }
        }
    }
    assert!(ran > 0, "no SM 6.6 host with 32- or 64-lane waves");
}

fn read_lanes_on_wave32(
    wave64: bool, body: &[u32], inputs: &[u32], mut check: impl FnMut(u32, usize, u32),
) {
    use windows::Win32::Graphics::Direct3D12::*;
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("hardware: no SM 6.6 adapter; skipped");
        return;
    };
    let mut caps = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
    // SAFETY: OPTIONS1 expects this structure's layout.
    unsafe {
        host.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1,
            (&raw mut caps).cast(), size_of_val(&caps) as u32).unwrap();
    }
    if !caps.WaveOps.as_bool() || !(caps.WaveLaneCountMin..=caps.WaveLaneCountMax).contains(&32) {
        eprintln!("hardware: no physical Wave32; skipped");
        return;
    }
    let wave = if wave64 { 64 } else { 32 };
    let native = native_of(body, wave64, wave);
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let shader = lowered_on(&native, &p, &HashSet::new(), 32).expect("lower lane fixture");
    if let Some(path) = validator::Validator::default_path() {
        validator::Validator::load(Some(&path)).unwrap().validate(&mut shader.dxil.clone()).unwrap();
    }
    let (root, pso) = host.compute_pipeline(&shader).unwrap();
    for &input in inputs {
        let mut ud = vec![0; shader.user_data_dwords().max(1) as usize];
        for arg in &shader.user_data {
            if arg.root == RootType::Constants && arg.dword == 0 {
                ud[arg.index as usize] = input;
            }
        }
        let got = host.dispatch(&root, &pso, &Dispatch {
            roots: vec![(0, Root::Constants(ud))],
            views: &[View::RawUav(wave)],
            samplers: &[],
            groups: [1, 1, 1],
        }).unwrap();
        assert_eq!(got[0].len(), wave as usize);
        for (lane, &word) in got[0].iter().enumerate() {
            check(input, lane, word);
        }
    }
}

#[test]
fn standalone_readfirstlane_uses_the_entire_guest_wave() {
    // No other instruction crosses lanes. Select the first active lane
    // (or lane 0 for empty EXEC) and broadcast its number after restoring EXEC.
    let mut failures = Vec::new();
    for wave64 in [false, true] {
        let wave = if wave64 { 64 } else { 32 };
        for masked in [false, true] {
            let mut body = Vec::new();
            if masked {
                body.extend([
                    0x7d86_0000, // v_cmp_le_u32 vcc, s0, v0
                    if wave64 { 0xbe8c_246a } else { 0xbe8c_3c6a }, // and_saveexec s12, vcc
                ]);
            }
            body.push(0x7e0c_0500); // v_readfirstlane_b32 s6, v0
            if masked {
                body.push(if wave64 { 0xbefe_040c } else { 0xbefe_030c }); // restore EXEC
            }
            body.extend([
                0x7e08_0206, // v_mov_b32 v4, s6
                0x340a_0082, // v_lshlrev_b32 v5, 2, v0
                0xe070_1000, 0x8002_0405, // store v4 by lane
            ]);
            let inputs = if masked { vec![0, 7, wave - 1, wave] } else { vec![0] };
            read_lanes_on_wave32(wave64, &body, &inputs, |min, lane, got| {
                let want = if masked && min < wave { min } else { 0 };
                if got != want && failures.len() < 12 {
                    failures.push(format!("Wave{wave} masked={masked}, min={min}, lane {lane}: {got} != {want}"));
                }
            });
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn readfirstlane_of_a_uniform_texture_load_does_not_require_a_divergent_meeting() {
    // A branch skips the region when its EXEC is empty. The LDS dword is
    // private to each lane; no inter-lane communication is needed here.
    // Every participating lane reads the same texel from a read-only SRV.
    let body = [
        0xf40c_0402, 0xfa00_0020, // s_load_dwordx8 s[16:23], s[4:5], 32
        0x3406_0083, // v_lshlrev_b32 v3, 3, v0 (8 bytes per lane's output)
        0x340c_0082, // v_lshlrev_b32 v6, 2, v0 (4 bytes per lane in LDS)
        0x7d88_0000, // v_cmp_gt_u32 vcc, s0, v0
        0xbe8c_246a, // s_and_saveexec_b64 s[12:13], vcc
        0xbf88_0011, // s_cbranch_execz skip to EXEC restore
        0xd834_0000, 0x0000_0006, // ds_write_b32 v6, v0
        0xbf8c_c07f, // s_waitcnt lgkmcnt(0)
        0xd8d8_0000, 0x0400_0006, // ds_read_b32 v4, v6
        0x7e04_0201, // v_mov_b32 v2, s1 (x)
        0x7e0a_0280, // v_mov_b32 v5, 0 (y)
        0xf000_110a, 0x0004_0202, 0x0000_0005, // image_load v2, [v2,v5], s[16:23], 2D R
        0xbf8c_0000, // s_waitcnt 0
        0x7e0e_0502, // v_readfirstlane_b32 s7, v2
        0x7e04_0207, // v_mov_b32 v2, s7
        0xe070_1000, 0x8002_0203, // store texel bits to this lane's first dword
        0xe070_1004, 0x8002_0403, // store LDS value to this lane's second dword
        0xbefe_040c, // s_mov_b64 exec, s[12:13]
    ];
    // Two guest waves avoid the independent single-wave LDS policy.
    let mut program = native_of(&body, true, 128);
    let StageIo::Cs(cs) = &mut program.io else { unreachable!() };
    cs.rsrc2 |= 1 << 15; // 512 bytes LDS
    program.used.push(UsedResource {
        kind: ResourceType::Srv,
        root: RootType::Table,
        table_offset_dwords: 8,
        lower_bound: 0,
        stride: 0,
        dwords: 8,
        user_data: 4,
        slot: 1,
    });
    let p = ir::build(&program.code, true, program.vgprs).unwrap();
    let local = |n: &NativeProgram, p: &ir::Program| {
        let st = structure::structure(p).unwrap();
        let res = resource::track(p, &n.layout, n.stage, Some(&st)).unwrap();
        let io = io::raise(p, n).unwrap();
        lower::first_lane::local_reads(&lower::Parts {
            native: n, p, st: &st, io: &io, res: &res,
            inputs: vec![], outputs: vec![], prims: vec![], mesh_stride: 0,
        })
    };
    assert_eq!(local(&program, &p).len(), 1);
    // A lane-varying coordinate, or the same coordinate through a UAV,
    // cannot be substituted for the actual first lane.
    let mut varying = body;
    varying[12] = 0x7e04_0300; // v_mov_b32 v2, v0
    let code = native_of(&varying, true, 128).code;
    let variant = ir::build(&code, true, program.vgprs).unwrap();
    assert!(local(&program, &variant).is_empty());
    let wide = HashSet::new();
    // Exact mode still wants the full wave here. Only the existing final
    // host-local policy can avoid that requirement for a varying source.
    assert_eq!(lowered_with_wave(&program, &variant, &wide).0, Some(64));
    let (wave, compat) = lower::with_local_waves_any(|| lowered_with_wave(&program, &variant, &wide));
    assert_ne!(wave, Some(64));
    let mut writable = program.clone();
    writable.used[1].kind = ResourceType::Uav;
    assert!(local(&writable, &p).is_empty());
    let (wave, texture) = lowered_with_wave(&program, &p, &wide);
    assert_ne!(wave, Some(64));
    // An elementwise chain is also constant within the participating lanes
    // even though its value depends on the SGPR at dispatch time.
    let mut arithmetic = body;
    arithmetic[12..17].copy_from_slice(&[
        0x7e04_2201, // v_cvt_f32_ubyte0 v2, s1
        0x7e04_5702, // v_rcp_iflag_f32 v2, v2
        0x0e04_04f6, // v_mul_legacy_f32 v2, 4.0, v2
        0x7e04_0f02, // v_cvt_u32_f32 v2, v2
        0xbf80_0000, // s_nop
    ]);
    let code = native_of(&arithmetic, true, 128).code;
    let p = ir::build(&code, true, program.vgprs).unwrap();
    assert_eq!(local(&program, &p).len(), 1);
    let (wave, arithmetic) = lowered_with_wave(&program, &p, &wide);
    assert_ne!(wave, Some(64));
    if let Some(path) = validator::Validator::default_path() {
        let mut validator = validator::Validator::load(Some(&path)).unwrap();
        for shader in [&texture, &arithmetic, &compat] {
            validator.validate(&mut shader.dxil.clone()).unwrap();
        }
    }
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware adapter; skipped GPU readback");
        return;
    };
    let texels = [[2.0f32, 0.0, 0.0, 1.0], [3.0f32, 0.0, 0.0, 1.0]];
    for (shader, tex_read, cases) in [
        (&texture, true, &[(49, 1), (31, 0), (0, 0), (105, 0), (128, 1)][..]),
        (&arithmetic, false, &[(49, 0x103), (105, 5)][..]),
    ] {
        let (root, pso) = host.compute_pipeline(shader).expect("no cross-half read required");
        for &(last, input) in cases {
            let mut ud = vec![0; shader.user_data_dwords().max(1) as usize];
            for arg in &shader.user_data {
                if arg.root == RootType::Constants {
                    ud[arg.index as usize] = [last, input, 0, 0][arg.dword as usize];
                }
            }
            let got = host.dispatch(&root, &pso, &Dispatch {
                roots: vec![(0, Root::Constants(ud))],
                views: &[View::RawUav(256), View::Texture(2, 1, &texels)],
                samplers: &[],
                groups: [1, 1, 1],
            }).unwrap();
            let value = if tex_read { texels[input as usize][0].to_bits() } else { 4 / (input & 0xff) };
            assert_eq!(got[0].len(), 256);
            for (lane, pair) in got[0].chunks_exact(2).enumerate() {
                let want = if lane < last as usize { [value, lane as u32] } else { [0, 0] };
                assert_eq!(pair, want, "last={last}, input={input}, lane={lane}");
            }
        }
    }
}

#[test]
fn readfirstlane_of_a_mac_observes_its_implicit_vgpr_input() {
    // Source 0 and v5 are alike, but v2 is the lane-dependent accumulator
    // and has a smaller register number than the explicit vector source.
    let body = [
        0x7e04_0d00, // v_cvt_f32_u32 v2, v0 (lane number)
        0x7e0a_02f2, // v_mov_b32 v5, 1.0
        0x5604_0af2, // v_fmac_f32 v2, 1.0, v5: v2 += 1.0
        0x7e0c_0502, // v_readfirstlane_b32 s6, v2
        0x7e08_0206, // v_mov_b32 v4, s6
        0x340a_0082, // v_lshlrev_b32 v5, 2, v0
        0xe070_1000, 0x8002_0405, // store selected word by lane
    ];
    for wave64 in [false, true] {
        read_lanes_on_wave32(wave64, &body, &[0], |_, lane, got| {
            assert_eq!(got, 1.0f32.to_bits(), "Wave64={wave64}, lane {lane}, got {:?}", f32::from_bits(got));
        });
    }
}

#[test]
fn dpp_fetch_inactive_controls_the_source_not_the_destination() {
    // Choose lane 1 of each quad / octet, including when that source has
    // EXEC clear. The other active destinations must still write; the
    // inactive destination must retain its old sentinel.
    let mut failures = Vec::new();
    for wave64 in [false, true] {
        for (group, encoding) in [(4, "DPP16 quad"), (8, "DPP8")] {
            for fetch in [false, true] {
                let perm = if group == 4 {
                    [0x7e06_02fa, 0xff00_5500 | (u32::from(fetch) << 18)]
                } else {
                    [0x7e06_02e9 + u32::from(fetch), 0x2492_4900]
                };
                let body = [
                    0x7e06_02ff, 1234, // destination sentinel
                    0x7d8a_0000, // v_cmp_ne_u32 vcc, s0, v0
                    if wave64 { 0xbe8c_246a } else { 0xbe8c_3c6a }, // and_saveexec s12, vcc
                    perm[0], perm[1], // v_mov_b32_dpp v3, v0
                    if wave64 { 0xbefe_040c } else { 0xbefe_030c }, // restore EXEC
                    0x340a_0082, // v_lshlrev_b32 v5, 2, v0
                    0xe070_1000, 0x8002_0305, // store v3 by lane
                ];
                let inputs = if wave64 { &[1, 41, 42] } else { &[1, 9, 10] };
                read_lanes_on_wave32(wave64, &body, inputs, |disabled, lane, got| {
                    let lane = lane as u32;
                    let src = lane / group * group + 1;
                    let want = if lane == disabled {
                        1234
                    } else if src == disabled && !fetch {
                        0
                    } else {
                        src
                    };
                    if got != want {
                        failures.push(format!("wave64={wave64} {encoding} FI={fetch}, disabled={disabled}, lane {lane}: {got} != {want}"));
                    }
                });
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `program()` for a host of 32-lane waves, with the branches closing `wide` taken wave-wide.
fn lowered(native: &NativeProgram, p: &ir::Program, wide: &HashSet<usize>) -> Result<HostShader, ShaderError> {
    lowered_on(native, p, wide, 32)
}

/// [`lowered`] for a host whose waves have at most `host_wave` lanes.
fn lowered_on(
    native: &NativeProgram,
    p: &ir::Program,
    wide: &HashSet<usize>,
    host_wave: u32,
) -> Result<HostShader, ShaderError> {
    lowered_counted(native, p, wide, host_wave, false)
}

fn lowered_counted(
    native: &NativeProgram,
    p: &ir::Program,
    wide: &HashSet<usize>,
    host_wave: u32,
    counted: bool,
) -> Result<HostShader, ShaderError> {
    let st = structure::structure_wide(p, wide).expect("structure");
    let res = resource::track(p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(p, native).expect("io::raise");
    let was = lower::TEST_HOST_WAVE.replace(Some(host_wave));
    let lowered = lower::lower_counted(&lower::Parts {
        native,
        p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    }, counted);
    lower::TEST_HOST_WAVE.set(was);
    let lowered = lowered?;
    Ok(HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views,
    })
}

#[test]
fn a_sum_of_halves_over_the_wave_is_the_consoles_tree_bit_for_bit() {
    // thread t holds the 16-bit float with bits 0x3C00 + 37 t (1.0 and up, with odd
    // mantissas, so that additions round); all of them store the wave's sum
    let mut words = vec![
        0x340C_0085, // v_lshlrev_b32 v6, 5, v0
        0x340E_0082, // v_lshlrev_b32 v7, 2, v0
        0x4A0E_0F06, // v_add_nc_u32 v7, v6, v7
        0x4A0E_0F00, // v_add_nc_u32 v7, v0, v7
        0x4A0E_0EFF,
        0x0000_3C00, // v_add_nc_u32 v7, 0x3c00, v7
    ];
    // (the wave OR's words with v_add_f16 for v_or_b32: opcode 50 for 28)
    words.extend(super::wave::WAVE_OR_V7_TO_S7.iter().map(|&w| if w >> 25 == 28 { w & 0x01FF_FFFF | 50 << 25 } else { w }));
    words.extend_from_slice(&[
        0x7E00_0207, // v_mov_b32 v0, s7
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
    ]);
    let native = native(&words);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    assert_eq!(p.blocks.iter().flat_map(|b| &b.insts).filter(|i| i.name() == "v_add_f16").count(), 6);
    let shader = lowered(&native, &p, &HashSet::new()).expect("lower");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    // the console's sum: lanes 2k and 2k+1, then pairs, ... each addition rounded to 16 bits
    // (to nearest, ties to even); values here are normal numbers
    let wide = |h: u16| f32::from_bits((u32::from(h >> 10) + 112) << 23 | u32::from(h & 0x3FF) << 13);
    let narrow = |f: f32| {
        let b = f.to_bits();
        let h = ((b >> 23) - 112) << 10 | (b >> 13 & 0x3FF);
        let rest = b & 0x1FFF;
        (h + u32::from(rest > 0x1000 || rest == 0x1000 && h & 1 == 1)) as u16
    };
    let add = |a: u16, b: u16| narrow(wide(a) + wide(b));
    let terms: Vec<u16> = (0..64u16).map(|t| 0x3C00 + 37 * t).collect();
    let mut tree = terms.clone();
    while tree.len() > 1 {
        tree = tree.chunks(2).map(|c| add(c[0], c[1])).collect();
    }
    let in_a_row = terms.iter().copied().reduce(add).unwrap();
    assert_ne!(tree[0], in_a_row, "these terms tell the tree from another order");
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return;
    };
    let (root, pso) = match host.compute_pipeline(&shader) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("the hardware device does not take this program (waves of 32?): {e}; not run");
            return;
        }
    };
    let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    let out = host
        .dispatch(
            &root,
            &pso,
            &Dispatch {
                roots: vec![(0, Root::Constants(ud))],
                views: &[View::RawUav(1)],
                samplers: &[],
                groups: [1, 1, 1],
            },
        )
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    // (the high half is lane 0's term's: zero)
    assert_eq!(out[0][0], u32::from(tree[0]), "tree {:#x}, in a row {in_a_row:#x}", tree[0]);
    eprintln!("ran on the hardware device: the sum {:#x} of the console's tree", tree[0]);
}

/// "Some lane is left" of a mask operation as a number: an upscaler's programs wait for
/// other groups in a loop that ends when every lane saw its flag, or after enough rounds:
/// both tests become -1 or 0 and SCC of `timeout | ~waiting` ends it.
#[test]
fn some_lane_of_a_mask_is_a_number_the_whole_wave_agrees_on() {
    let native = native(&[
        0xD765_0001,
        0x0001_00C1, // v_mbcnt_lo_u32_b32 v1, -1, 0
        0xD766_0001,
        0x0002_02C1, // v_mbcnt_hi_u32_b32 v1, -1, v1
        0x7D84_0200, // v_cmp_eq_u32 vcc, s0, v1
        0x8792_7E6A, // s_and_b64 s[18:19], vcc, exec
        0x8592_80C1, // s_cselect_b64 s[18:19], -1, 0
        0xBF09_8501, // s_cmp_ge_u32 s1, 5
        0x8594_80C1, // s_cselect_b64 s[20:21], -1, 0
        0x8B92_1214, // s_orn2_b64 s[18:19], s[20:21], s[18:19]
        0x8506_8081, // s_cselect_b32 s6, 1, 0
        0x7E04_0206, // v_mov_b32 v2, s6
        0xE070_0000,
        0x8002_0200, // buffer_store_dword v2, off, s[8:11], 0
    ]);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let shader = on_64_lanes(&native, &p);
    // (lane s0 waits, if there is one; s1 rounds)
    for (wait, rounds, done) in [(0, 0, 0), (37, 4, 0), (63, 4, 0), (64, 0, 1), (37, 5, 1), (64, 9, 1)] {
        let Some(out) = dispatched(&shader, &[wait, rounds]) else {
            return;
        };
        assert_eq!(out, done, "lane {wait} after {rounds} rounds");
    }
}

/// `native` for a host of 64-lane waves.
fn on_64_lanes(native: &NativeProgram, p: &ir::Program) -> HostShader {
    let st = structure::structure(p).expect("structure");
    let res = resource::track(p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(p, native).expect("io::raise");
    let was = lower::TEST_HOST_WAVE.replace(Some(64));
    let lowered = lower::lower(&lower::Parts {
        native,
        p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    });
    lower::TEST_HOST_WAVE.set(was);
    let lowered = lowered.expect("lower");
    assert_eq!(lowered.wave_size, Some(64));
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    shader
}

/// Dword 0 of the UAV after `shader` ran with root constants `constants`; none without a
/// device that takes it.
fn dispatched(shader: &HostShader, constants: &[u32]) -> Option<u32> {
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return None;
    };
    let (root, pso) = match host.compute_pipeline(shader) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("the hardware device does not take this program (waves of 64?): {e}; not run");
            return None;
        }
    };
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    for u in &shader.user_data {
        if u.root == RootType::Constants {
            ud[u.index as usize] = constants.get(u.dword as usize).copied().unwrap_or(0);
        }
    }
    let out = host
        .dispatch(
            &root,
            &pso,
            &Dispatch {
                roots: vec![(0, Root::Constants(ud))],
                views: &[View::RawUav(1)],
                samplers: &[],
                groups: [1, 1, 1],
            },
        )
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    Some(out[0][0])
}

/// The same sum inside `if (t >= s0) { ... }` on a host of 64-lane waves: the lanes below s0
/// are elsewhere, and count as +0 in the console's tree.
#[test]
fn a_sum_of_halves_where_not_every_lane_runs_on_a_wave_of_64() {
    let mut words = vec![
        0x340C_0085, // v_lshlrev_b32 v6, 5, v0
        0x340E_0082, // v_lshlrev_b32 v7, 2, v0
        0x4A0E_0F06, // v_add_nc_u32 v7, v6, v7
        0x4A0E_0F00, // v_add_nc_u32 v7, v0, v7
        0x4A0E_0EFF,
        0x0000_3C00, // v_add_nc_u32 v7, 0x3c00, v7
        0x7D86_0000, // v_cmp_le_u32 vcc, s0, v0
        0xBE8C_246A, // s_and_saveexec_b64 s[12:13], vcc
        0xBF88_0000 | 23, // s_cbranch_execz to the restore of EXEC
    ];
    words.extend(super::wave::WAVE_OR_V7_TO_S7.iter().map(|&w| if w >> 25 == 28 { w & 0x01FF_FFFF | 50 << 25 } else { w }));
    words.extend_from_slice(&[
        0x7E00_0207, // v_mov_b32 v0, s7
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
        0xBEFE_040C, // s_mov_b64 exec, s[12:13]
    ]);
    let native = native(&words);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let shader = on_64_lanes(&native, &p);
    let wide = |h: u16| match h {
        0 => 0.0,
        h => f32::from_bits((u32::from(h >> 10) + 112) << 23 | u32::from(h & 0x3FF) << 13),
    };
    let narrow = |f: f32| {
        if f == 0.0 {
            return 0;
        }
        let b = f.to_bits();
        let h = ((b >> 23) - 112) << 10 | (b >> 13 & 0x3FF);
        let rest = b & 0x1FFF;
        (h + u32::from(rest > 0x1000 || rest == 0x1000 && h & 1 == 1)) as u16
    };
    for from in [0u32, 1, 5, 31, 32, 37, 63] {
        let mut tree: Vec<u16> = (0..64u16).map(|t| if u32::from(t) < from { 0 } else { 0x3C00 + 37 * t }).collect();
        while tree.len() > 1 {
            tree = tree.chunks(2).map(|c| narrow(wide(c[0]) + wide(c[1]))).collect();
        }
        let Some(out) = dispatched(&shader, &[from]) else {
            return;
        };
        assert_eq!(out, u32::from(tree[0]), "lanes from {from}");
    }
}

/// The console's 16-bit wave sum where the lanes at or past s0 have left the program (a
/// thread past the end of the data): on the console they add +0, and after each step of the
/// tree they hold their run's partial sum all the same. On a host of 64-lane waves (AMD) the
/// lanes that are here read each partner run's sum from a lane of it that is here.
#[test]
fn a_sum_of_halves_where_lanes_have_left_is_the_consoles_tree_bit_for_bit() {
    let mut words = vec![
        0x7DA8_0000, // v_cmpx_gt_u32 exec, s0, v0: the lanes below s0 stay
        0, // s_cbranch_execz to the end (filled in below)
        0x340C_0085, // v_lshlrev_b32 v6, 5, v0
        0x340E_0082, // v_lshlrev_b32 v7, 2, v0
        0x4A0E_0F06, // v_add_nc_u32 v7, v6, v7
        0x4A0E_0F00, // v_add_nc_u32 v7, v0, v7
        0x4A0E_0EFF,
        0x0000_3C00, // v_add_nc_u32 v7, 0x3c00, v7
    ];
    words.extend(super::wave::WAVE_OR_V7_TO_S7.iter().map(|&w| if w >> 25 == 28 { w & 0x01FF_FFFF | 50 << 25 } else { w }));
    words.extend_from_slice(&[
        0x7E00_0207, // v_mov_b32 v0, s7
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
    ]);
    // past every word after it, to the program's end
    words[1] = 0xBF88_0000 | (words.len() as u32 - 2);
    let native = native(&words);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let shader = lowered_on(&native, &p, &HashSet::new(), 64).expect("lower");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let wide = |h: u16| {
        if h == 0 {
            0.0
        } else {
            f32::from_bits((u32::from(h >> 10) + 112) << 23 | u32::from(h & 0x3FF) << 13)
        }
    };
    let narrow = |f: f32| {
        if f == 0.0 {
            return 0;
        }
        let b = f.to_bits();
        let h = ((b >> 23) - 112) << 10 | (b >> 13 & 0x3FF);
        let rest = b & 0x1FFF;
        (h + u32::from(rest > 0x1000 || rest == 0x1000 && h & 1 == 1)) as u16
    };
    let add = |a: u16, b: u16| narrow(wide(a) + wide(b));
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = false;
    for stay in [64u32, 63, 40, 33, 32, 17, 5, 1] {
        let terms: Vec<u16> = (0..64u32)
            .map(|t| if t < stay { (0x3C00 + 37 * t) as u16 } else { 0 })
            .collect();
        let mut tree = terms.clone();
        while tree.len() > 1 {
            tree = tree.chunks(2).map(|c| add(c[0], c[1])).collect();
        }
        let Some(got) = on_the_card(&shader, [stay, 0]) else {
            return;
        };
        ran = true;
        // (the high half is lane 0's term's: zero)
        assert_eq!(got, u32::from(tree[0]), "{stay} lanes stay: got {got:#x}, the console's tree {:#x}", tree[0]);
    }
    if ran {
        eprintln!("ran on the hardware device: the console's tree with lanes gone, in every case");
    }
}

/// The host conversion can round this halfway sum either toward zero
/// (0x4201) or to nearest even (0x4202).
#[test]
fn a_16_bit_sum_uses_the_host_conversion() {
    let words = [
        0x7E0E_02FF,
        0x0000_3C03, // v_mov_b32 v7, 0x3c03
        0x7E0C_02FF,
        0x0000_4000, // v_mov_b32 v6, 0x4000
        0x6400_0D07, // v_add_f16 v0, v7, v6
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
    ];
    let native = native(&words);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    assert!(p.blocks.iter().flat_map(|b| &b.insts).any(|i| i.name() == "v_add_f16"));
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let shader = lowered(&native, &p, &HashSet::new()).expect("lower");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return;
    };
    let Ok((root, pso)) = host.compute_pipeline(&shader) else {
        eprintln!("the hardware device does not take this program; not run");
        return;
    };
    let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    let out = host
        .dispatch(
            &root,
            &pso,
            &Dispatch {
                roots: vec![(0, Root::Constants(ud))],
                views: &[View::RawUav(1)],
                samplers: &[],
                groups: [1, 1, 1],
            },
        )
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    let got = out[0][0] & 0xFFFF;
    assert!(got == 0x4201 || got == 0x4202, "{got:#x}");
}

#[test]
fn a_wave_or_inside_a_lane_branch_needs_the_branch_wave_wide() {
    for (skip, name) in [(0xBF88_0000, "s_cbranch_execz"), (0xBF84_0000, "s_cbranch_scc0")] {
        a_wave_or_inside(skip, name);
    }
}

fn a_wave_or_inside(skip: u32, name: &str) {
    let native = program(skip);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let branch = (0..p.blocks.len())
        .find(|&b| p.blocks[b].insts.last().is_some_and(|i| i.name() == name))
        .expect("the branch");
    // per lane, the two host waves cannot meet inside the branch
    lower::take_needs();
    let per_lane = lowered(&native, &p, &HashSet::new());
    assert!(
        matches!(&per_lane, Err(ShaderError::Unsupported { what, .. }) if *what == "a wave reduction where not every lane runs"),
        "{:?}",
        per_lane.err()
    );
    // ... and the lowering names the block, around which that branch is the one to widen
    let needs = lower::take_needs();
    let st = structure::structure(&p).expect("structure");
    assert_eq!(lower::branches_around(&st, &needs), Some(vec![branch]));
    // (taken, past the body, when every lane's bit is clear)
    assert_eq!(st.wave_any[branch], Some(false));
    // wave-wide, every lane runs the reduction (EXEC stays a guard on what it does there)
    let wide = HashSet::from([branch]);
    let st = structure::structure_wide(&p, &wide).expect("structure");
    let inside = match p.blocks[branch].exit {
        ir::Exit::Branch { not_taken, .. } => not_taken,
        _ => unreachable!(),
    };
    assert!(st.guards[inside].iter().any(Option::is_some));
    let shader = lowered(&native, &p, &wide).expect("lower");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    // On a GPU that takes waves of 32 (two host waves for the console's one): the OR is of
    // both halves, whichever half's lanes take the branch.
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return;
    };
    let (root, pso) = match host.compute_pipeline(&shader) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("the hardware device does not take this program (waves of 32?): {e}; not run");
            return;
        }
    };
    // (threads below s0 take the branch; thread t gives bit t >> 1)
    for (below, expected) in [(64u32, u32::MAX), (40, 0x000F_FFFF), (33, 0x0001_FFFF), (10, 0x1F), (1, 1)] {
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        for u in &shader.user_data {
            if let (RootType::Constants, 0, 0) = (u.root, u.slot, u.dword) {
                ud[u.index as usize] = below;
            }
        }
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[View::RawUav(1)],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
        assert_eq!(out[0][0], expected, "{name}: {below} threads in the branch");
    }
    eprintln!("ran on the hardware device ({name}): the OR of both halves in every case");
}

/// Runs `shader` on the hardware device with the root constants `s0`, `s1` and gives dword 0
/// of the UAV; None (and a line) without a device that takes it.
fn on_the_card(shader: &HostShader, constants: [u32; 2]) -> Option<u32> {
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return None;
    };
    let Ok((root, pso)) = host.compute_pipeline(shader) else {
        eprintln!("the hardware device does not take this program; not run");
        return None;
    };
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    for u in &shader.user_data {
        if let (RootType::Constants, 0, d @ 0..=1) = (u.root, u.slot, u.dword) {
            ud[u.index as usize] = constants[d as usize];
        }
    }
    let out = host
        .dispatch(
            &root,
            &pso,
            &Dispatch {
                roots: vec![(0, Root::Constants(ud))],
                views: &[View::RawUav(1)],
                samplers: &[],
                groups: [1, 1, 1],
            },
        )
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    Some(out[0][0])
}

/// A 32-lane console wave. A register holds a lane mask on one path (the lanes below s0)
/// and a number on the other, and is read as a number after the join, as the trace programs
/// keep their lanes' masks and their node numbers on one stack
/// (`deferred_tiled:CS_LaserLightShadowRaytracing`, s46 at 0x104, 0x75c and 0x188). The
/// mask arrives as the ballot of its lanes.
#[test]
fn a_lane_mask_joined_with_a_number_is_read_as_the_number_it_is() {
    let words = [
        0x7D88_0000, // v_cmp_gt_u32 vcc_lo, s0, v0
        0xBE94_036A, // s_mov_b32 s20, vcc_lo
        0xBF06_8001, // s_cmp_eq_u32 s1, 0
        0xBF85_0001, // s_cbranch_scc1 over the next
        0xBE94_0385, // s_mov_b32 s20, 5
        0x7E00_0214, // v_mov_b32 v0, s20
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
    ];
    let native = native_of(&words, false, 32);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let shader = lowered(&native, &p, &HashSet::new()).expect("lower");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (below, other, expected) in [(32u32, 0u32, u32::MAX), (10, 0, 0x3FF), (0, 0, 0), (10, 1, 5)] {
        let Some(got) = on_the_card(&shader, [below, other]) else { return };
        assert_eq!(got, expected, "{below} lanes in the mask, s1 = {other}");
    }
    eprintln!("ran on the hardware device: the mask's bits, or the number");
}

/// A 32-lane console wave. `if (t < s0) { ... SCC = (s1 == 7) }` and a branch on SCC after
/// the join: the skip brings the SCC of `s_and_saveexec` ("some lane is left") along
/// (`rtdirectionalshadows:CS_RTShadowTrace32HQ_TiledFarOnly`, 0x360-0x39c). On the console
/// the skip is taken by the wave, so with some lane inside every lane sees the inner test.
/// A lane that skipped on its own would see "some lane is left" instead: refused per lane,
/// right with the branch taken wave-wide. Lane 31 stores what it saw.
#[test]
fn scc_of_a_mask_operation_joined_with_a_scalar_test_needs_the_skip_wave_wide() {
    let words = [
        0x7D88_0000, // v_cmp_gt_u32 vcc_lo, s0, v0
        0xBE8D_3C6A, // s_and_saveexec_b32 s13, vcc_lo
        0xBF88_0001, // s_cbranch_execz over the next
        0xBF06_8701, // s_cmp_eq_u32 s1, 7
        0xBEFE_030D, // s_mov_b32 exec_lo, s13
        0xBF85_0002, // s_cbranch_scc1 to "seven"
        0x7E0A_0281, // v_mov_b32 v5, 1
        0xBF82_0001, // s_branch over the next
        0x7E0A_0282, // seven: v_mov_b32 v5, 2
        0x7DA4_009F, // v_cmpx_eq_u32 exec_lo, 31, v0
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16 | 5 << 8, // buffer_store_dword v5, off, s[8:11], 0
    ];
    let native = native_of(&words, false, 32);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let branch = (0..p.blocks.len())
        .find(|&b| p.blocks[b].insts.last().is_some_and(|i| i.name() == "s_cbranch_execz"))
        .expect("the skip");
    lower::take_needs();
    let per_lane = lowered(&native, &p, &HashSet::new());
    assert!(
        matches!(&per_lane, Err(ShaderError::Unsupported { what, .. }) if *what == "a lane mask read as data"),
        "{:?}",
        per_lane.err()
    );
    let st = structure::structure(&p).expect("structure");
    assert_eq!(lower::branches_around(&st, &lower::take_needs()), Some(vec![branch]));
    let shader = lowered(&native, &p, &HashSet::from([branch])).expect("lower");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // (lanes below s0 inside, s1) -> what lane 31 stores: 2 if SCC was set at the branch
    for (below, s1, expected) in [(0u32, 7u32, 1u32), (10, 7, 2), (10, 3, 1), (32, 3, 1), (32, 7, 2)] {
        let Some(got) = on_the_card(&shader, [below, s1]) else { return };
        assert_eq!(got, expected, "{below} lanes inside, s1 = {s1}");
    }
    eprintln!("ran on the hardware device: the inner test's SCC for every lane once some lane is inside");
}

/// A dispatch counted in threads: of the last group only the lanes below the
/// count store (after DexNom/VIctory bc3cd4b0).
#[test]
fn the_lanes_past_a_count_of_threads_do_not_run() {
    // Each lane that runs adds 1 to counter[local x].
    let native = native(&[
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0
        0x7e04_0281, // v_mov_b32 v2, 1
        0xe0c8_1000, 0x8002_0201, // buffer_atomic_add v2, v1, s[8:11], 0 offen
    ]);
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let shader = lowered_counted(&native, &p, &HashSet::new(), 64, true).unwrap();
    let limit = shader
        .user_data
        .iter()
        .find(|u| u.root == RootType::Other(super::USER_DISPATCH_THREADS_X))
        .unwrap();
    assert_eq!((limit.slot, limit.dword), (0, 64));
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(true) else { return };
    let Ok((root, pso)) = host.compute_pipeline(&shader) else { return };
    for count in [0u32, 1, 7, 63, 64, 65, 74, 77, 127, 128] {
        let mut constants = vec![0; shader.user_data_dwords() as usize];
        constants[limit.index as usize] = count;
        let result = host
            .dispatch(&root, &pso, &Dispatch {
                roots: vec![(0, Root::Constants(constants))],
                views: &[View::RawUav(68)],
                samplers: &[],
                groups: [2, 1, 1],
            })
            .unwrap();
        let active = if count == 0 { 128 } else { count };
        for (i, &word) in result[0].iter().enumerate().take(64) {
            let i = i as u32;
            assert_eq!(word, u32::from(i < active) + u32::from(i + 64 < active), "count {count}, word {i}");
        }
    }
}

/// The wave size a lowering of `native` at a host of 32-lane waves asks for, and the shader.
fn lowered_with_wave(
    native: &NativeProgram,
    p: &ir::Program,
    wide: &HashSet<usize>,
) -> (Option<u32>, HostShader) {
    let st = structure::structure_wide(p, wide).expect("structure");
    let res = resource::track(p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(p, native).expect("io::raise");
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let lowered = lower::lower(&lower::Parts {
        native,
        p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    });
    lower::TEST_HOST_WAVE.set(was);
    let lowered = lowered.expect("lower");
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views,
    };
    (lowered.wave_size, shader)
}

/// Two console waves in a group of 128 threads, each run as two host waves of 32. Lane t goes
/// round a per-lane loop (t >> 4) + 1 times: it writes its sum to LDS and adds that of lane
/// t ^ 63 (in the other host wave of its console wave) with no barrier between, as one console
/// wave may; after the loop every lane adds lane 63's sum (`v_readlane_b32`). The loop's back
/// edge is taken as the console takes it, by each console wave as a whole, and the two console
/// waves go round 4 and 8 times: their host waves meet per console wave
/// ([`lower::with_pair_meetings`]). A group barrier in the loop would wait for the threads of
/// the console wave that left it (`CS_DefragHeap_ComputeRelocations`, groups of 128, whose
/// console waves walk a heap each its own way).
#[test]
fn console_waves_of_one_group_meet_on_their_own_in_loops_of_their_own() {
    let words = [
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0: this lane's LDS dword
        0x3A06_00BF, // v_xor_b32 v3, 63, v0
        0x3406_0682, // v_lshlrev_b32 v3, 2, v3: the partner lane's (other half, same wave)
        0x4A04_0000, // v_add_nc_u32 v2, s0, v0: the sum starts at s0 + t
        0x2C0E_0084, // v_lshrrev_b32 v7, 4, v0
        0x4A0E_0E81, // v_add_nc_u32 v7, 1, v7: rounds (t >> 4) + 1
        0x7E0A_0280, // v_mov_b32 v5, 0
        0xBE8E_047E, // s_mov_b64 s[14:15], exec
        0xD834_0000,
        0x0000_0201, // loop: ds_write_b32 v1, v2
        0xD8D8_0000,
        0x0400_0003, // ds_read_b32 v4, v3
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0x4A04_0902, // v_add_nc_u32 v2, v2, v4
        0x4A0A_0A81, // v_add_nc_u32 v5, 1, v5
        0x7DA8_0B07, // v_cmpx_gt_u32 exec, v7, v5: the lanes with rounds left
        0xBF89_FFF7, // s_cbranch_execnz loop
        0xBEFE_040E, // s_mov_b64 exec, s[14:15]
        0xD760_0007,
        0x0001_7F02, // v_readlane_b32 s7, v2, 63
        0x4A04_0407, // v_add_nc_u32 v2, s7, v2
        0xE070_1000,
        0x8002_0201, // buffer_store_dword v2, v1, s[8:11], 0 offen
    ];
    let mut native = native_of(&words, true, 128);
    if let StageIo::Cs(cs) = &mut native.io {
        cs.rsrc2 |= 1 << 15; // 512 bytes of LDS
    }
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let back = (0..p.blocks.len())
        .find(|&b| p.blocks[b].insts.last().is_some_and(|i| i.name() == "s_cbranch_execnz"))
        .expect("the back edge");
    // per lane, the loop's LDS write and read stand where not every lane runs: still 64 lanes,
    // and the lowering names the loop
    lower::take_needs();
    let (wave, _) = lower::with_pair_meetings(|| lowered_with_wave(&native, &p, &HashSet::new()));
    assert_eq!(wave, Some(64));
    let needs = lower::take_needs();
    let st = structure::structure(&p).expect("structure");
    assert_eq!(lower::with_pair_meetings(|| lower::branches_around(&st, &needs)), Some(vec![back]));
    // the back edge taken per console wave: waves of 32, meeting per console wave
    let wide = HashSet::from([back]);
    let (wave, shader) = lower::with_pair_meetings(|| lowered_with_wave(&native, &p, &wide));
    assert_eq!(wave, Some(32));
    assert!(lower::take_needs().is_empty());
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    // the console: each wave's lanes in step, writes before reads
    let console = |s0: u32| {
        let mut out = [0u32; 128];
        let mut lds = [0u32; 128];
        for w in 0..2u32 {
            let lanes = 64 * w..64 * w + 64;
            let mut sum: Vec<u32> = lanes.clone().map(|t| s0.wrapping_add(t)).collect();
            for round in 0..8 {
                let on: Vec<u32> = lanes.clone().filter(|t| round < (t >> 4) + 1).collect();
                if on.is_empty() {
                    break;
                }
                for &t in &on {
                    lds[t as usize] = sum[(t - 64 * w) as usize];
                }
                for &t in &on {
                    let k = (t - 64 * w) as usize;
                    sum[k] = sum[k].wrapping_add(lds[(t ^ 63) as usize]);
                }
            }
            let last = sum[63];
            for t in lanes {
                out[t as usize] = sum[(t - 64 * w) as usize].wrapping_add(last);
            }
        }
        out
    };
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return;
    };
    let (root, pso) = match host.compute_pipeline(&shader) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("the hardware device does not take this program: {e}; not run");
            return;
        }
    };
    for s0 in [0u32, 1000, 0xFFFF_FF00] {
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        for u in &shader.user_data {
            if let (RootType::Constants, 0, 0) = (u.root, u.slot, u.dword) {
                ud[u.index as usize] = s0;
            }
        }
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[View::RawUav(128)],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
        let want = console(s0);
        assert_eq!(&out[0][..128], &want[..], "s0 = {s0:#x}");
    }
    eprintln!("ran on the hardware device: both console waves' loops, as the console runs them");
}

/// Which LDS accesses need the host waves of their console wave to meet
/// ([`lower::LdsOrder`]): before a barrier a lane writes its dword and reads it back (the
/// order counts); after it the lanes read and add with atomics only (it does not: a read
/// there may see another lane's atomic, so it is not taken as alike in every lane).
#[test]
fn lds_accesses_after_the_last_plain_write_need_no_meeting() {
    let words = [
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0
        0xD834_0000,
        0x0000_0001, // ds_write_b32 v1, v0
        0xD8D8_0000,
        0x0400_0001, // ds_read_b32 v4, v1
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0xBF8A_0000, // s_barrier
        0xD8D8_0000,
        0x0500_0001, // ds_read_b32 v5, v1
        0xD800_0000,
        0x0000_0001, // ds_add_u32 v1, v0
    ];
    let mut native = native_of(&words, true, 128);
    if let StageIo::Cs(cs) = &mut native.io {
        cs.rsrc2 |= 1 << 15;
    }
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let order = lower::lds_order(&p, &st);
    let name = |&(b, i): &(usize, usize)| (p.blocks[b].insts[i].name(), p.blocks[b].insts[i].machine.offset);
    let mut unordered: Vec<_> = order.unordered.iter().map(name).collect();
    unordered.sort_unstable_by_key(|x| x.1);
    let unstable: Vec<_> = order.unstable.iter().map(name).collect();
    assert_eq!(unordered.iter().map(|x| x.0).collect::<Vec<_>>(), ["ds_read_b32", "ds_add_u32"]);
    assert_eq!(unstable.iter().map(|x| x.0).collect::<Vec<_>>(), ["ds_read_b32"]);
    assert!(unordered[0].1 > 0x10, "the read after the barrier");
}

/// 64 threads, one console wave, 512 bytes of LDS; the threads from s0 up are live. Thread 0,
/// if it is live, sets the LDS up (dword 0 = 0, dword 1 = all ones) as the water's tiled light
/// does; every live thread then takes the minimum of dword 1 and its own index (an LDS
/// atomic), reads it back and stores it to dword 0 of the UAV.
fn nearest_live_thread() -> NativeProgram {
    let mut native = native(&[
        0x7D86_0000, // v_cmp_le_u32 vcc, s0, v0
        0xBE8C_246A, // s_and_saveexec_b64 s[12:13], vcc
        0x7E0A_0280, // v_mov_b32 v5, 0
        0x7E0C_02C1, // v_mov_b32 v6, -1
        0xBE8E_047E, // s_mov_b64 s[14:15], exec
        0x7DA4_0080, // v_cmpx_eq_u32 exec, 0, v0
        0xD838_0100,
        0x0006_0505, // ds_write2_b32 v5, v5, v6 offset1:1
        0xBEFE_040E, // s_mov_b64 exec, s[14:15]
        0xD81C_0004,
        0x0000_0005, // ds_min_u32 v5, v0 offset:4
        0xD8D8_0004,
        0x0700_0005, // ds_read_b32 v7, v5 offset:4
        0x7E00_0307, // v_mov_b32 v0, v7
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
        0xBEFE_040C, // s_mov_b64 exec, s[12:13]
    ]);
    if let StageIo::Cs(cs) = &mut native.io {
        cs.rsrc2 |= 1 << 15; // 512 bytes of LDS
    }
    native
}

/// A group whose thread 0 is not live does not run the program's own set-up of its LDS. Run
/// as two host waves, every thread stores that set-up at the group's start
/// (`lower::lds_start`), so the group does not work with what the host's memory held.
#[test]
fn a_groups_lds_starts_as_the_programs_first_store_leaves_it() {
    let native = nearest_live_thread();
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    assert_eq!(lower::lds_start(&p), [(0, 0), (1, u32::MAX)]);
    let shader_of = |on: bool| {
        let was = lower::TEST_LDS_START.replace(Some(on));
        let (wave, shader) = lowered_with_wave(&native, &p, &HashSet::new());
        lower::TEST_LDS_START.set(was);
        assert_eq!(wave, Some(32));
        shader
    };
    let (with, without) = (shader_of(true), shader_of(false));
    assert_ne!(with.dxil, without.dxil, "two stores more in the entry block");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        for shader in [&with, &without] {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation failed");
        }
    }
    // on a card of 32-lane waves: the nearest live thread, whether thread 0 is live or not
    for s0 in [0, 1, 37, 63] {
        let Some(out) = dispatched(&with, &[s0]) else {
            return;
        };
        assert_eq!(out, s0, "the threads below {s0} are not live");
    }
    eprintln!("ran on the hardware device: a group's LDS starts as its own set-up leaves it");
}

/// Only a plain store of constants that stands before every other LDS access is a set-up.
#[test]
fn an_lds_start_is_a_first_store_of_constants_only() {
    let start = |words: &[u32]| {
        let mut native = native(words);
        if let StageIo::Cs(cs) = &mut native.io {
            cs.rsrc2 |= 1 << 15;
        }
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        lower::lds_start(&p)
    };
    // an atomic first: the program counts on what is there
    assert!(start(&[
        0x7E0A_0280, // v_mov_b32 v5, 0
        0x7E0C_02C1, // v_mov_b32 v6, -1
        0xD81C_0004,
        0x0000_0005, // ds_min_u32 v5, v0 offset:4
        0xD838_0100,
        0x0006_0505, // ds_write2_b32 v5, v5, v6 offset1:1
    ])
    .is_empty());
    // a thread's own value: not a constant
    assert!(start(&[
        0x7E0A_0280, // v_mov_b32 v5, 0
        0xD834_0000,
        0x0000_0005, // ds_write_b32 v5, v0
    ])
    .is_empty());
    // one dword, at a byte offset
    assert_eq!(
        start(&[
            0x7E0A_0280, // v_mov_b32 v5, 0
            0x7E0C_02C1, // v_mov_b32 v6, -1
            0xD834_0008,
            0x0000_0605, // ds_write_b32 v5, v6 offset:8
        ]),
        [(2, u32::MAX)]
    );
    // no LDS access at all
    assert!(start(&[0x7E0A_0280]).is_empty());
}

/// `if (t < s0) { for (s6 = 1; s6 < s1; s6++) {} }`: with no lane below s0 the console does not
/// run the loop. Its skip may be left out only while the loop is left alone: for a program
/// taken wave-wide it stays (`ir::without_skips`, `loops_kept`), and the wave takes it.
#[test]
fn a_skip_around_a_loop_on_a_scalar_test_is_kept_for_the_wave_to_take() {
    let native = native(&[
        0x7D88_0000, // v_cmp_gt_u32 vcc, s0, v0
        0xBE8C_246A, // s_and_saveexec_b64 s[12:13], vcc
        0xBF88_0004, // s_cbranch_execz past the loop
        0xBE86_0380, // s_mov_b32 s6, 0
        0x8106_8106, // loop: s_add_i32 s6, s6, 1
        0xBF09_0106, // s_cmp_ge_u32 s6, s1
        0xBF84_FFFD, // s_cbranch_scc0 loop
        0xBEFE_040C, // s_mov_b64 exec, s[12:13]
    ]);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let skips = |p: &ir::Program| {
        p.blocks.iter().flat_map(|b| &b.insts).filter(|i| i.name() == "s_cbranch_execz").count()
    };
    assert_eq!(skips(&p), 1);
    let out = ir::without_skips(&p, true, false).expect("left out: nothing after it reads s6 or SCC");
    assert_eq!(skips(&out), 0);
    assert!(ir::without_skips(&p, true, true).is_none(), "kept: the loop goes round on s6 < s1");
}

/// A console wave32 program with console lanes (`v_mbcnt`) in a 32 x 2 group: thread (x, y)
/// stores 1 at dword 32y + x. Every dword must be written once: the host's relabelled thread
/// ids are a bijection of the group. A 32-lane host need not give a host wave a 32-aligned run
/// of flat ids (2-D groups are filled from 16 x 2 tiles on NVIDIA and RDNA), so the first flat
/// id of a wave rounded down gave two waves the same ids (issue #1243); the waves now take
/// their threads from a group counter. With `VICTORY_THREAD_TICKET=0` (the old rounding) the
/// count of dwords written is printed, not checked: it depends on the card.
#[test]
fn the_console_threads_of_a_two_dimensional_group_are_each_given_once() {
    let words = [
        0xD765_0003, // v_mbcnt_lo_u32_b32 v3, exec_lo, 0
        0x0001_007E,
        0x3408_0285, // v_lshlrev_b32 v4, 5, v1
        0x4A08_0104, // v_add_nc_u32 v4, v4, v0
        0x3408_0882, // v_lshlrev_b32 v4, 2, v4
        0x7E0A_0281, // v_mov_b32 v5, 1
        0x38 << 26 | 0x1C << 18 | 1 << 12,
        0x80 << 24 | 2 << 16 | 5 << 8 | 4, // buffer_store_dword v5, v4, s[8:11], 0 offen
    ];
    let mut native = native_of(&words, false, 64);
    native.io = StageIo::Cs(ComputeIo {
        rsrc2: 5 << 1 | 1 << 11, // 5 user SGPRs, thread ids x and y in v0, v1
        threads: [32, 2, 1],
    });
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let lower_with = |ticket: bool| {
        // SAFETY: tests that read this switch hold ONE_AT_A_TIME
        unsafe { std::env::set_var("VICTORY_THREAD_TICKET", if ticket { "1" } else { "0" }) };
        let shader = lowered_on(&native, &p, &HashSet::new(), 32);
        unsafe { std::env::remove_var("VICTORY_THREAD_TICKET") };
        shader.expect("lower")
    };
    let shader = lower_with(true);
    let old = lower_with(false);
    assert_ne!(shader.dxil, old.dxil, "the counter is used for a group of two host waves");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return;
    };
    let run = |shader: &HostShader| -> Option<Vec<u32>> {
        let (root, pso) = match host.compute_pipeline(shader) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("the hardware device does not take this program: {e}; not run");
                return None;
            }
        };
        let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[View::RawUav(64)],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
        Some(out[0][..64].to_vec())
    };
    let Some(got) = run(&shader) else { return };
    let missing: Vec<usize> = (0..64).filter(|&i| got[i] != 1).collect();
    assert!(missing.is_empty(), "dwords not written once: {missing:?}");
    if let Some(before) = run(&old) {
        let written = before.iter().filter(|&&d| d == 1).count();
        eprintln!("the old rounding on this device: {written} of 64 dwords written");
    }
    eprintln!("ran on the hardware device: 64 of 64 console threads, each once");
}
