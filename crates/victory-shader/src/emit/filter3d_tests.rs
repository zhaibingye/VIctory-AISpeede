//! A level-0 sample of a 3D texture with a linear, clamping immediate sampler.

use super::host::{Dispatch, Host, Root, View};
use super::intersect_tests::build_compute_shader;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};

/// Texture size per axis.
const N: u32 = 4;

/// A normalized point and optional signed texel offsets, as in SAMPLE_LZ_O.
type Sample = ([f32; 3], Option<[i32; 3]>);
const PLAIN: [Sample; 4] = [
    ([0.3, 0.55, 0.8], None),
    ([0.125, 0.125, 0.125], None),
    ([0.01, 0.99, 0.5], None),
    ([0.7, 0.2, 0.33], None),
];

/// A trilinear lookup in the test texture whose texel (x, y, z) holds
/// (x, 10 y, 100 z, 1). The signed offsets are expressed in texels.
fn reference((point, offset): Sample) -> [f32; 4] {
    let offset = offset.unwrap_or([0; 3]);
    let [x, y, z] = std::array::from_fn(|k| {
        (point[k] * N as f32 - 0.5 + offset[k] as f32).clamp(0.0, (N - 1) as f32)
    });
    [x, 10.0 * y, 100.0 * z, 1.0]
}

/// Immediate clamp / linear / point-mip sampler; each lookup stores RGBA.
fn program(cases: &[Sample], a16: bool) -> NativeProgram {
    let mut words = vec![
        0xBE81_0380, // s_mov_b32 s1, 0
        0xF40C_0400,
        0xFA00_0000, // s_load_dwordx8 s[16:23], s[0:1], 0: the 3D SRV
        0xF408_0300,
        0xFA00_0020, // s_load_dwordx4 s[12:15], s[0:1], 32: the output UAV
        0x7E1E_0280, // v_mov_b32 v15, 0: output byte offsets
    ];
    // s_mov_b32 s24..s27: the sampler words.
    for (k, w) in [0x92u32, 0x00C0_0000, 0x1450_0000, 0]
        .into_iter()
        .enumerate()
    {
        words.extend([0xBE98_03FF + ((k as u32) << 16), w]);
    }
    for (i, &(point, offset)) in cases.iter().enumerate() {
        let mut next = 0;
        if let Some([x, y, z]) = offset {
            // RDNA 2 ISA §8.2.5: a separate address dword, 6-bit signed
            // X/Y/Z fields at bits 0, 8 and 16.
            let field = |v: i32| (v as u32) & 0x3f;
            let packed = field(x) | field(y) << 8 | field(z) << 16;
            words.extend([0x7E00_02FF, packed]); // v_mov_b32 v0, offset
            next = 1;
        }
        if a16 {
            assert_eq!(point, [0.375; 3]); // the centered offset cases
            words.extend([0x7E00_02FF | (next << 17), 0x3600_3600]); // f16 xy
            words.extend([0x7E00_02FF | ((next + 1) << 17), 0x0000_3600]); // f16 z
        } else {
            for v in point {
                words.extend([0x7E00_02FF | (next << 17), v.to_bits()]);
                next += 1;
            }
        }
        // SAMPLE_LZ(_O) 3D (dim 2), dmask xyzw, v0... -> v[10:13],
        // resource s[16:23], sampler s[24:27].
        let op = if offset.is_some() { 0x37 } else { 0x27 };
        words.extend([0xF000_0F10 | (op << 18), 0x00C4_0A00 | (u32::from(a16) << 30)]);
        for ch in 0..4u32 {
            // buffer_store_dword v<10+ch>, v15, s[12:15], 0 offen offset:...
            words.extend([
                0xE070_1000 | ((i as u32 * 4 + ch) * 4),
                0x8003_000F | ((10 + ch) << 8),
            ]);
        }
    }
    words.push(0xBF81_0000); // s_endpgm
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 16,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 0,
            slot: 0,
        }],
        used: [(ResourceType::Srv, 0, 8), (ResourceType::Uav, 8, 4)]
            .map(|(kind, at, dwords)| UsedResource {
                kind,
                root: RootType::Table,
                table_offset_dwords: at,
                lower_bound: 0,
                stride: 0,
                dwords,
                user_data: 0,
                slot: 0,
            })
            .to_vec(),
        io: StageIo::Cs(ComputeIo {
            rsrc2: 2 << 1,
            threads: [1, 1, 1],
        }),
        code: words.into_iter().flat_map(u32::to_le_bytes).collect(),
    }
}

fn translate(cases: &[Sample], a16: bool) -> super::HostShader {
    let mut shader = build_compute_shader(&program(cases, a16)).expect("translates").0;
    // (The tests' builder leaves the root signature's samplers out.)
    shader.static_samplers = shader
        .samplers
        .iter()
        .map(|&w| super::StaticSampler::from_words(w))
        .collect();
    shader
}

#[test]
fn the_immediate_sampler_is_linear_with_point_mip() {
    let shader = translate(&PLAIN, false);
    assert_eq!(shader.static_samplers[0].filter, 0x14);
    assert_eq!(shader.static_samplers[0].address, [3, 3, 3]);
}

/// The host sampler gives the trilinear values, on WARP and on hardware.
#[test]
fn the_host_sampler_filters_linearly() {
    check_samples(&PLAIN, false);
}

#[test]
fn sample_3d_lz_offset_preserves_the_signed_z_field() {
    let center = [0.375; 3];
    let cases = [
        (center, Some([0, 0, 1])),
        (center, Some([0, 0, -1])),
        (center, Some([1, -1, 2])),
        (center, Some([-1, 2, 0])),
    ];
    check_samples(&cases, false);
    check_samples(&cases, true);
}

fn check_samples(cases: &[Sample], a16: bool) {
    let shader = translate(cases, a16);
    let texels: Vec<[f32; 4]> = (0..N * N * N)
        .map(|i| {
            [
                (i % N) as f32,
                10.0 * (i / N % N) as f32,
                100.0 * (i / (N * N)) as f32,
                1.0,
            ]
        })
        .collect();
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (name, warp) in [("WARP", true), ("hardware", false)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {name} device; skipped");
            continue;
        };
        let (root, pso) = host.compute_pipeline(&shader).unwrap();
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(
                        0,
                        Root::Constants(vec![0; shader.user_data_dwords() as usize]),
                    )],
                    views: &[
                        View::Texture3D(N, N, N, &texels),
                        View::RawUav(4 * cases.len() as u32),
                    ],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .unwrap();
        let got: Vec<f32> = out[0].iter().copied().map(f32::from_bits).collect();
        for (i, &case) in cases.iter().enumerate() {
            let want = reference(case);
            for ch in 0..4 {
                let g = got[4 * i + ch];
                // The card's weights have 8 fractional bits.
                let tolerance = 0.01 * (1.0 + want[ch].abs());
                assert!(
                    (g - want[ch]).abs() <= tolerance,
                    "{name} a16={a16} at {case:?} channel {ch}: {g} not {}",
                    want[ch]
                );
            }
        }
        ran += 1;
    }
    assert!(ran > 0, "no SM 6.6 device available");
}
