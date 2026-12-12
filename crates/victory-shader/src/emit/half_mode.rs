//! Static MODE fields needed by half arithmetic and FP32 floor conversion.
//! Each bit in a dataflow set represents a possible value of a two-bit field.
use super::{Fields, Inst, Operand, Program, Site};
use std::collections::{HashMap, VecDeque};

const ANY: u8 = 0b1111;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Round {
    Nearest,
    Up,
    Down,
    Zero,
}

const MODES: [Round; 4] = [Round::Nearest, Round::Up, Round::Down, Round::Zero];

fn transfer(inst: &Inst, before: u8, field: u16, setter: &str, imm_bit: u16) -> u8 {
    match (inst.name(), &inst.fields) {
        (name, Fields::Sopp { imm }) if name == setter => 1 << ((imm >> imm_bit) & 3),
        (
            "s_setreg_imm32_b32" | "s_setreg_b32",
            Fields::Sop {
                imm: Some(hw), src, ..
            },
        ) if hw & 63 == 1 => {
            // HW_REG_MODE. A partial write can change either bit while
            // leaving the other bit (or both) untouched.
            let shift = (hw >> 6) & 31;
            let size = (hw >> 11) + 1;
            let mask = (((u32::MAX >> (32 - size)) << shift) >> field) as u8 & 3;
            if mask == 0 {
                return before;
            }
            let value = match src.as_slice() {
                [Operand::Literal(v)] => Some(((v << shift) >> field) as u8 & mask),
                _ => None,
            };
            let mut after = 0;
            for old in 0..4 {
                if before & (1 << old) == 0 {
                    continue;
                }
                for new in 0..4 {
                    if (old ^ new) & !mask == 0 && value.is_none_or(|v| new & mask == v) {
                        after |= 1 << new;
                    }
                }
            }
            after
        }
        ("s_call_b64" | "s_swappc_b64", _) => ANY,
        _ => before,
    }
}

pub(super) fn known_rounding(p: &Program) -> HashMap<Site, Round> {
    known_field(p, 2, "s_round_mode", 2, |name, state| {
        (matches!(name, "v_cvt_f16_f32" | "v_fma_f16" | "v_fmac_f16") && state.is_power_of_two())
            .then(|| MODES[state.trailing_zeros() as usize])
    })
}

pub(super) fn known_floor_denorm_input(p: &Program) -> HashMap<Site, bool> {
    known_field(p, 4, "s_denorm_mode", 0, |name, state| {
        if name != "v_cvt_flr_i32_f32" {
            return None;
        }
        // FP_DENORM bit 0 controls whether subnormal inputs are allowed.
        match (state & 0b0101 != 0, state & 0b1010 != 0) {
            (false, true) => Some(true),
            (true, false) => Some(false),
            _ => None,
        }
    })
}

fn known_field<T>(
    p: &Program,
    field: u16,
    setter: &str,
    imm_bit: u16,
    at_use: impl Fn(&str, u8) -> Option<T>,
) -> HashMap<Site, T> {
    let mut out = HashMap::new();
    if !p
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .any(|i| i.name() == setter || i.name() == "s_setreg_imm32_b32")
    {
        return out;
    }
    // The entry mode is unknown here. Back edges and branch joins add
    // possibilities; a shader's dominating write can narrow them again.
    let mut entry = vec![0; p.blocks.len()];
    let mut pending = VecDeque::from([0]);
    entry[0] = ANY;
    let transfer = |state, inst: &Inst| transfer(inst, state, field, setter, imm_bit);
    while let Some(b) = pending.pop_front() {
        let exit = p.blocks[b]
            .insts
            .iter()
            .fold(entry[b], transfer);
        for next in p.blocks[b].exit.successors() {
            if exit & !entry[next] != 0 {
                entry[next] |= exit;
                pending.push_back(next);
            }
        }
    }
    for (b, mut mode) in entry.into_iter().enumerate().filter(|(_, m)| *m != 0) {
        for (i, inst) in p.blocks[b].insts.iter().enumerate() {
            if let Some(value) = at_use(inst.name(), mode) {
                out.insert((b, i), value);
            }
            mode = transfer(mode, inst);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_fma_and_fmac_share_the_same_mode_proof() {
        const FMAC: u32 = 0x6c06_0501; // v_fmac_f16 v3, v1, v2
        let words = [
            FMAC, // entry rounding unknown
            0xbfa4_0004, // half round up
            FMAC,
            0xd74b_0003, 0x040e_0501, // v_fma_f16 v3, v1, v2, v3
            0xb980_0081, // write one half-mode bit from s0
            FMAC,
            0xbf81_0000,
        ];
        let code: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let p = crate::ir::build(&code, false, 8).unwrap();
        let modes = known_rounding(&p);
        let seen: Vec<_> = p.blocks[0].insts.iter().enumerate()
            .filter(|(_, inst)| matches!(inst.name(), "v_fma_f16" | "v_fmac_f16"))
            .map(|(i, _)| modes.get(&(0, i)).copied())
            .collect();
        assert_eq!(seen, [None, Some(Round::Up), Some(Round::Up), None]);
    }

    #[test]
    fn half_round_state_joins_and_tracks_partial_mode_writes() {
        const CVT: u32 = 0x7e00_1501;
        let words: [u32; 15] = [
            0xbfa4_0000, // s_round_mode 0
            0xbf06_0100, // s_cmp_eq_u32 s0, s1
            0xbf84_0001, // branch past the mode change on SCC=0
            0xbfa4_000c, // s_round_mode 12
            CVT,
            0xbfa4_0000, // overwrite both bits, makes the previous join irrelevant
            0xba80_0801,
            3, // hwreg(MODE,0,2), only f32 rounding
            CVT,
            0xba80_00c1,
            1, // hwreg(MODE,3,1), half mode's upper bit
            CVT,
            0xb980_0081, // hwreg(MODE,2,1), dynamic low half-mode bit from s0
            CVT,
            0xbf81_0000,
        ];
        let code: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let p = crate::ir::build(&code, false, 8).unwrap();
        let modes = known_rounding(&p);
        let seen: Vec<_> = p
            .blocks
            .iter()
            .enumerate()
            .flat_map(|(b, block)| {
                let modes = &modes;
                block
                    .insts
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| i.name() == "v_cvt_f16_f32")
                    .map(move |(i, _)| modes.get(&(b, i)).copied())
            })
            .collect();
        assert_eq!(seen, [None, Some(Round::Nearest), Some(Round::Down), None]);
    }
}
