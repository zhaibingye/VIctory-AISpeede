//! A bounded trip-count proof for scalar induction loops. Fail closed: a
//! loop which does not match this proof retains the normal stage cap.
use std::collections::HashMap;

use crate::gfx10::{Fields, Operand};
use crate::ir::{Exit, Inst, Program, Reg, VCC, Value};

const TRIP_CEILING: u32 = 1 << 16;

/// A post-tested unsigned loop with one back edge: a header phi initialized
/// to a constant, an increment by a known step and a latch comparing that
/// updated value against a constant. No dynamic trip count or wrapping
/// recurrence is accepted. Any additional exit can only shorten the loop.
pub(super) fn trip_count(
    p: &Program,
    rpo: &[usize],
    defs: &HashMap<Value, usize>,
    header: usize,
) -> Option<u32> {
    let incoming = p.blocks[header]
        .preds
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, b)| rpo[b] != usize::MAX);
    let mut back = incoming.clone().filter(|&(_, b)| rpo[b] >= rpo[header]);
    let (latch_slot, latch) = back.next()?;
    if back.next().is_some() {
        return None;
    }
    let block = &p.blocks[latch];
    let Exit::Branch { taken, not_taken } = block.exit else {
        return None;
    };
    let branch = block.insts.last()?;
    if branch.name() != "s_cbranch_scc1" || taken != header || not_taken == header {
        return None;
    }
    let scc = branch.read(Reg::Scc)?;
    let cmp = block
        .insts
        .iter()
        .find(|i| i.write(Reg::Scc) == Some(scc))?;
    let inclusive = match cmp.name() {
        "s_cmp_lt_u32" => false,
        "s_cmp_le_u32" => true,
        _ => return None,
    };
    let Fields::Sop { src, .. } = &cmp.fields else {
        return None;
    };
    let [left, right] = src.as_slice() else {
        return None;
    };
    let next = scalar(cmp, left)?;
    let bound = constant(p, defs, cmp, right)?;
    let step = block
        .insts
        .iter()
        .find(|i| i.writes.iter().any(|&(_, v)| v == next))?;
    let Fields::Sop { src, dst, imm, .. } = &step.fields else {
        return None;
    };
    let (prior, increment) = match step.name() {
        "s_add_i32" | "s_add_u32" => {
            let [left, right] = src.as_slice() else {
                return None;
            };
            if let Some(k) = constant(p, defs, step, right) {
                (scalar(step, left)?, k)
            } else {
                (scalar(step, right)?, constant(p, defs, step, left)?)
            }
        }
        "s_addk_i32" => (
            scalar(step, dst.as_ref()?)?,
            i32::from((*imm)? as i16) as u32,
        ),
        _ => return None,
    };
    let phi = p.blocks[header]
        .phis
        .iter()
        .find(|phi| phi.value == prior)?;
    if !matches!(phi.reg, Reg::S(code) if code < VCC) || phi.args.get(latch_slot) != Some(&next) {
        return None;
    }
    let mut start = None;
    for (slot, _) in incoming.filter(|&(_, b)| b != latch) {
        let value = value_constant(p, defs, *phi.args.get(slot)?)?;
        if start.is_some_and(|s| s != value) {
            return None;
        }
        start = Some(value);
    }
    iterations(start?, increment, bound, inclusive)
}

fn iterations(start: u32, increment: u32, bound: u32, inclusive: bool) -> Option<u32> {
    if increment == 0 {
        return None;
    }
    // First comparison happens after an increment. Work in u64 so the
    // proof can reject a recurrence which wraps before reaching its exit.
    let (start, step) = (u64::from(start), u64::from(increment));
    let exit = u64::from(bound) + u64::from(inclusive);
    let count = exit.saturating_sub(start).div_ceil(step).max(1);
    (count <= u64::from(TRIP_CEILING) && start + count * step <= u64::from(u32::MAX))
        .then_some(count as u32)
}

fn scalar(inst: &Inst, op: &Operand) -> Option<Value> {
    match *op {
        Operand::Scalar { code, dwords: 1 } if code < VCC => inst.read(Reg::S(code)),
        _ => None,
    }
}

fn inline(op: &Operand) -> Option<u32> {
    match *op {
        Operand::Literal(x) => Some(x),
        Operand::Const(code @ 128..=208) => crate::resource::inline(code),
        _ => None,
    }
}

fn constant(p: &Program, defs: &HashMap<Value, usize>, inst: &Inst, op: &Operand) -> Option<u32> {
    inline(op).or_else(|| value_constant(p, defs, scalar(inst, op)?))
}

fn value_constant(p: &Program, defs: &HashMap<Value, usize>, v: Value) -> Option<u32> {
    let inst = p.blocks[*defs.get(&v)?]
        .insts
        .iter()
        .find(|i| i.writes.iter().any(|&(_, x)| x == v))?;
    let Fields::Sop { src, imm, .. } = &inst.fields else {
        return None;
    };
    match inst.name() {
        "s_mov_b32" => inline(src.first()?),
        "s_movk_i32" => Some(i32::from((*imm)? as i16) as u32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::iterations;

    #[test]
    fn finite_trip_bound_excludes_wrap_zero_step_and_unsafe_length() {
        assert_eq!(iterations(0, 1, 4097, false), Some(4097));
        assert_eq!(iterations(3, 2, 4099, true), Some(2049));
        assert_eq!(iterations(10, 1, 0, false), Some(1));
        assert_eq!(iterations(u32::MAX - 1, 2, u32::MAX, false), None);
        assert_eq!(iterations(0, 1, u32::MAX, true), None);
        assert_eq!(iterations(0, 0, 42, false), None);
        assert_eq!(iterations(0, 1, 65537, false), None);
    }
}
