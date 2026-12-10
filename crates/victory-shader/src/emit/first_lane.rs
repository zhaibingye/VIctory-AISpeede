//! Whether a first-lane read needs a wave exchange, before scheduling one.
use std::collections::{HashMap, HashSet};

use super::Parts;
use crate::gfx10::{Fields, Operand};
use crate::ir::{Inst, Reg, VCC, Value};
use crate::native::ResourceType;
use crate::resource::{Role, Source, table_use};

/// SSA results of reads which can take the current lane's value. This is a
/// local proof over *participating* lanes, not an assertion about inactive
/// VGPRs. We do not carry it across a control-flow edge or an EXEC guard.
/// For a load, require a known read-only SRV and identical coordinates at
/// the load (no sampler derivatives, per-lane descriptor, or status result).
pub(in crate::emit) fn local_reads(x: &Parts<'_>) -> HashSet<Value> {
    let st = x.st;
    let scalar: HashMap<_, _> = x
        .res
        .scalar
        .iter()
        .map(|(site, addr)| (*site, addr))
        .collect();
    let read_only: HashSet<_> = x
        .res
        .descriptors
        .iter()
        .filter_map(|d| {
            let Source::Loaded { load, first } = d.source else {
                return None;
            };
            let a = scalar.get(&load)?;
            let declared = table_use(x.native, a, first)?;
            (d.role == Role::Resource
                && a.dynamic.is_none()
                && a.offset % 4 == 0
                && (a.offset / 4).checked_add(u32::from(first))? == declared.table_offset_dwords
                && declared.kind == ResourceType::Srv
                && declared.dwords >= 8)
                .then_some(d.site)
        })
        .collect();
    let mut reads = HashSet::new();
    for (b, block) in x.p.blocks.iter().enumerate() {
        let mut alike = HashSet::new();
        for (i, inst) in block.insts.iter().enumerate() {
            if st.guards[b][i].is_some() {
                // The write could retain a different old value in some of
                // the lanes that reach this block. A guarded first-lane
                // read can also fall back to a lane outside this cohort.
                continue;
            }
            let uniform = |op: &Operand| match *op {
                Operand::Literal(_) | Operand::Const(128..=208 | 240..=248) => true,
                Operand::Scalar { code, dwords: 1 } if code < VCC => inst
                    .read(Reg::S(code))
                    .is_some_and(|v| !st.masks.contains_key(&v) && !st.highs.contains_key(&v)),
                Operand::Vector { reg, dwords } => (0..dwords).all(|d| {
                    reg.checked_add(d)
                        .and_then(|r| inst.read(Reg::V(r)))
                        .is_some_and(|v| alike.contains(&v))
                }),
                _ => false,
            };
            match (&inst.fields, inst.name()) {
                (Fields::Valu(v), "v_readfirstlane_b32") => {
                    if v.src.first().is_some_and(uniform) {
                        reads.extend(inst.writes.iter().map(|w| w.1));
                    }
                }
                (Fields::Valu(v), name) if elementwise(name, v) => {
                    if v.src.iter().all(uniform) {
                        alike.extend(
                            inst.writes
                                .iter()
                                .filter_map(|&(r, v)| matches!(r, Reg::V(_)).then_some(v)),
                        );
                    }
                }
                (
                    Fields::Image {
                        addr,
                        tfe: false,
                        lwe: false,
                        ..
                    },
                    "image_load" | "image_load_mip",
                ) if read_only.contains(&(b, i)) && addr.iter().all(uniform) => {
                    alike.extend(
                        inst.writes
                            .iter()
                            .filter_map(|&(r, v)| matches!(r, Reg::V(_)).then_some(v)),
                    );
                }
                _ => {}
            }
        }
    }
    reads
}

/// Only operations with no hidden data input (e.g. a MAC's accumulator,
/// a carry or lane selection) and no destination merge qualify.
fn elementwise(name: &str, v: &crate::gfx10::Valu) -> bool {
    v.dpp.is_none()
        && v.sdwa.is_none()
        && v.opsel == 0
        && matches!(name,
            "v_mov_b32" | "v_cvt_f32_ubyte0" | "v_rcp_iflag_f32" |
            "v_mul_legacy_f32" | "v_cvt_u32_f32")
}

pub(super) fn is_local(inst: &Inst, reads: &HashSet<Value>) -> bool {
    inst.writes.first().is_some_and(|w| reads.contains(&w.1))
}
