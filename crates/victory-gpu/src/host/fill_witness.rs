//! Probe the consumer that actually stopped submission, not the first host
//! event to overlap an arbitrary producer. Never supplies these bytes to the
//! runtime. No raw byte, address, hash or descriptor identity leaves this call.
use super::{HostList, Step, card_steps, read_blocked, read_into};
use std::time::Instant;

const MAX: usize = 4096; // inspect at most the first small fill in each wait
const MOST: usize = 32; // bounded even if a present stalls
static SAMPLES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(super) struct Sample {
    counts: [usize; 3], // opaque, slot, buffer
    bytes: usize,
    shapes: card_steps::FillShapes,
    src: usize,
    before: Option<Vec<u8>>,
    first_len: usize,
    first_declared_overlap: usize,
    receipt: super::copy_witness::Receipt,
    since: Instant,
}

pub(super) fn start(written: &[(usize, usize)], runs: &[&HostList]) -> Option<Sample> {
    use std::sync::atomic::Ordering::Relaxed;
    SAMPLES.fetch_update(Relaxed, Relaxed, |n| (n < MOST).then(|| n + 1)).ok()?;
    let mut counts = [0; 3];
    let mut bytes = 0usize;
    let mut first = None;
    for list in runs {
        for step in &list.deferred().copies {
            if let Step::Fill(_, src, len, dest) = step
                && src.checked_add(*len).is_some() && read_blocked(written, *src, *len)
            {
                counts[match dest {
                    None => 0, Some(card_steps::FillTo::Slot(..)) => 1,
                    Some(card_steps::FillTo::Buffer(_)) => 2,
                }] += 1;
                bytes = bytes.saturating_add(*len);
                first.get_or_insert((*src, *len));
            }
        }
    }
    let (src, first_len) = first.unwrap_or((0, 0));
    let first_declared_overlap = written.iter().find(|&&(lo, hi)| lo < src + first_len && src < hi)
        .map_or(0, |&(lo, hi)| hi - lo);
    let shapes = card_steps::fill_shapes(written, runs);
    let before = (first_len > 0 && first_len <= MAX).then(|| {
        let mut bytes = vec![0; first_len];
        read_into(src as *const u8, &mut bytes).then_some(bytes)
    }).flatten();
    let receipt = super::copy_witness::Operands::gather(written, runs).arm();
    Some(Sample { counts, bytes, shapes, src, before, first_len, first_declared_overlap, receipt, since: Instant::now() })
}

impl Sample {
    pub(super) fn finish(self) {
        // Take time before reading/formatting. Difference does not identify
        // the writer; equality of two samples is not proof of no intervening
        // writes, of CPU ownership, or that any wait can be removed.
        let us = self.since.elapsed().as_micros();
        self.receipt.finish();
        let different = self.before.and_then(|before| {
            let mut after = vec![0; before.len()];
            read_into(self.src as *const u8, &mut after).then(|| after.iter().zip(before).filter(|(a, b)| **a != *b).count())
        });
        tracing::info!(
            "fill wait witness: wait_us={us} blocked_opaque_slot_buffer={:?} bytes={} first_bytes={} first_declared_span={} \
             first_different_bytes={different:?} stage1_dependency_shape={:?} stage1_dependency_shape_without_copy_source={:?} \
             would_waive_cpu_copy_source_edges={} corresponding_cpu_copy_logical_bytes={} (dependency shape only; no \
             data/readiness, alias, holder, admission or time-saved proof)",
            self.counts, self.bytes, self.first_len, self.first_declared_overlap, self.shapes.original,
            self.shapes.without_copy_source, self.shapes.waived_copy_sources, self.shapes.waived_copy_bytes,
        );
    }
}
