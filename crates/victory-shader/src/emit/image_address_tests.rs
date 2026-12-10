//! Synthetic texture fixtures: values distinguish coordinate, array layer,
//! comparison reference and mip independently of how the host samples.
use super::host::View;
use super::intersect_tests::build_compute_shader;
use super::waterfall_tests::run;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};

fn program(body: &[u32], sampler: Option<[u32; 4]>) -> NativeProgram {
    let mut words = vec![
        0xbe81_0380, // s_mov_b32 s1, 0
        0xf40c_0400,
        0xfa00_0000, // s_load_dwordx8 s[16:23], s[0:1], 0
        0xf408_0300,
        0xfa00_0020, // s_load_dwordx4 s[12:15], s[0:1], 32
    ];
    if let Some(sampler) = sampler {
        for (i, word) in sampler.into_iter().enumerate() {
            words.extend([0xbe98_03ff | (i as u32) << 16, word]); // s24..s27
        }
    }
    words.extend_from_slice(body);
    words.push(0xbf81_0000);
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

fn mov(body: &mut Vec<u32>, reg: u32, bits: u32) {
    body.extend([0x7e00_02ff | reg << 17, bits]);
}

fn image(body: &mut Vec<u32>, op: u32, dim: u32, mask: u32, a16: bool) {
    let sampler = if op == 0xe { 0 } else { 6 << 21 };
    body.extend([
        0xf000_0000 | op << 18 | mask << 8 | dim << 3,
        0x0004_0800 | sampler | u32::from(a16) << 30,
    ]); // v8... = image(v0..., s[16:23], [s24:27] for sampling)
}

fn store(body: &mut Vec<u32>, words: u32, at: u32) {
    for i in 0..words {
        body.extend([0xe070_0000 | (at + i) * 4, 0x8003_0000 | (8 + i) << 8]);
    }
}

const POINT_CLAMP: [u32; 4] = [0x92, 0x00ff_f000, 0x1400_0000, 0];

fn check(body: &[u32], sampler: Option<[u32; 4]>, cmp: bool, view: View<'_>, expected: &[u32]) {
    let mut shader = build_compute_shader(&program(body, sampler))
        .unwrap_or_else(|e| panic!("translate: {e:?}"))
        .0;
    shader.static_samplers = shader
        .samplers
        .iter()
        .map(|&w| {
            let mut sampler = super::StaticSampler::from_words(w);
            if cmp {
                sampler.filter |= 0x80;
            }
            sampler
        })
        .collect();
    let outputs = run(&shader, &[view, View::RawUav(expected.len() as u32)]);
    assert!(!outputs.is_empty(), "no SM 6.6 adapter");
    for (device, got) in outputs {
        assert_eq!(got, expected, "{device}");
    }
}

#[test]
fn a16_sample_cmp_keeps_full_width_reference_and_packed_coordinates() {
    // RDNA 2 ISA §8.2.1: PCF reference ignores A16, whereas X and Y
    // share the following dword. Compare the f32 reference with R32 depth.
    let texels = [0.25, 0.75, 0.5, 1.0];
    let cases = [
        ([0.25f32, 0.25], 0x3f00_0000, 0.0f32),
        ([0.75, 0.25], 0x3f00_0000, 1.0),
        ([0.25, 0.75], 0x3f00_0001, 0.0),
        ([0.25, 0.75], 0x3eff_ffff, 1.0),
    ];
    for a16 in [false, true] {
        let mut body = Vec::new();
        for (i, ([x, y], reference, _)) in cases.into_iter().enumerate() {
            mov(&mut body, 0, reference);
            if a16 {
                let half = |x| if x == 0.25 { 0x3400 } else { 0x3a00 };
                mov(&mut body, 1, half(x) | half(y) << 16);
            } else {
                mov(&mut body, 1, x.to_bits());
                mov(&mut body, 2, y.to_bits());
            }
            image(&mut body, 0x2f, 1, 1, a16); // sample_c_lz, 2D, red
            store(&mut body, 1, i as u32);
        }
        let mut sampler = POINT_CLAMP;
        sampler[0] |= 1 << 12; // LESS
        check(
            &body,
            Some(sampler),
            true,
            View::CompareTexture(2, 2, &texels),
            &cases.map(|c| c.2.to_bits()),
        );
    }
}

#[test]
fn resinfo_places_the_1d_array_layer_count_in_depth() {
    // ISA §12.16 returns {width, height, depth, levels} in VGPR order.
    // Depth is the array size (Table 45); unlike width it does not mip down.
    for (dim, height) in [(5, Some(4u32)), (4, None)] {
        let mut body = Vec::new();
        let mut expected = Vec::new();
        for (i, (mip, mask)) in [(0, 0xf), (2, 0xf), (1, 0x4)].into_iter().enumerate() {
            mov(&mut body, 0, mip);
            image(&mut body, 0xe, dim, mask, false);
            let count = mask.count_ones();
            store(&mut body, count, expected.len() as u32);
            let channels = [8 >> mip, (height.unwrap_or(1) >> mip).max(1), 3, 3];
            expected.extend(
                channels
                    .into_iter()
                    .enumerate()
                    .filter_map(|(ch, value)| (mask & (1 << ch) != 0).then_some(value)),
            );
            assert_eq!(expected.len(), [4, 8, 9][i]);
        }
        let texels = vec![[0.0; 4]; if height.is_some() { 126 } else { 42 }];
        let view = View::TextureArray {
            width: 8,
            height,
            layers: 3,
            mips: 3,
            texels: &texels,
        };
        check(&body, None, false, view, &expected);
    }
}

#[test]
fn explicit_gather_uses_the_named_mip_and_array_slice() {
    // Distinguish the substitutions of mip 0, slice 0, and swapping the XY
    // gather positions. The footprints are wholly in-bounds at both levels.
    let mut texels = Vec::new();
    for layer in 0..3 {
        for (mip, size) in [(0, 8), (1, 4)] {
            for y in 0..size {
                for x in 0..size {
                    let texel = 100 * layer + 40 * mip + 8 * y + x;
                    texels.push([texel as f32, 0.0, 0.0, 1.0]);
                }
            }
        }
    }
    for array in [true, false] {
        let mut body = Vec::new();
        let mut expected = Vec::new();
        for (i, (slice, layer, mip, offset)) in [
            (2.0f32, 2, 0, false),
            (2.0, 2, 1, false),
            (1.0, 1, 1, true),
            (1.75, 2, 1, false),
            (-3.0, 0, 1, false),
            (9.0, 2, 1, false),
        ]
        .into_iter()
        .enumerate()
        {
            let start = u32::from(offset);
            if offset {
                mov(&mut body, 0, 0x3f01); // +1 X, -1 Y
            }
            mov(&mut body, start, 0.5f32.to_bits());
            mov(&mut body, start + 1, 0.5f32.to_bits());
            if array {
                mov(&mut body, start + 2, slice.to_bits());
            }
            mov(
                &mut body,
                start + 2 + u32::from(array),
                (mip as f32).to_bits(),
            );
            image(
                &mut body,
                if offset { 0x54 } else { 0x44 },
                if array { 5 } else { 1 },
                1,
                false,
            );
            store(&mut body, 4, i as u32 * 4);
            let base = if mip == 0 { 3 } else { 1 };
            let (x, y) = (base + i32::from(offset), base - i32::from(offset));
            let layer = if array { layer } else { 0 };
            expected.extend(
                [(x, y + 1), (x + 1, y + 1), (x + 1, y), (x, y)]
                    .map(|(x, y)| ((100 * layer + 40 * mip + 8 * y + x) as f32).to_bits()),
            );
        }
        let view = View::TextureArray {
            width: 8,
            height: Some(8),
            layers: if array { 3 } else { 1 },
            mips: 2,
            texels: if array { &texels } else { &texels[..80] },
        };
        check(&body, Some(POINT_CLAMP), false, view, &expected);
    }
}
