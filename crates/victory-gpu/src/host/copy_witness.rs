//! During a sampled CPU wait only, correlate its deferred Copy operands with
//! completed Direct Queue fetches about to merge. Aggregate only; this never
//! publishes a readiness decision. Earlier merge work, soft views, remapped
//! physical aliases, other queues and non-card producers are not observed.
use std::{sync::Mutex, time::Instant};
use super::{HostList, Step, place, torn::Landed, read_blocked, touches};

type Span = (usize, usize);
const LIMIT: usize = 64;
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

#[derive(Default)]
pub(super) struct Operands {
    edges: [usize; 3], // source only, dest only, both blocked
    bytes: [usize; 3],
    placed: [usize; 2], // source requires CPU, destination check for readers
    placed_reader: bool,
    src: Vec<Span>,
    dst: Vec<Span>,
    truncated: bool,
}

fn add(ranges: &mut Vec<Span>, item: Span, truncated: &mut bool) {
    if item.0 == item.1 || ranges.contains(&item) { return; }
    if ranges.len() == LIMIT { *truncated = true; } else { ranges.push(item); }
}

impl Operands {
    pub(super) fn gather(written: &[Span], runs: &[&HostList]) -> Self {
        let mut out = Self::default();
        let mut placed_dests = Vec::new();
        for list in runs {
            for step in &list.deferred().copies {
                match step {
                    &Step::Copy(dst, src, len) if len != 0 => {
                        let (Some(s), Some(d)) = (src.checked_add(len), dst.checked_add(len)) else { out.truncated = true; continue };
                        let source = read_blocked(written, src, len);
                        let dest = touches(written, dst, d);
                        let i = match (source, dest) { (true, false) => 0, (false, true) => 1, (true, true) => 2, _ => continue };
                        out.edges[i] += 1;
                        out.bytes[i] = out.bytes[i].saturating_add(len);
                        if source { add(&mut out.src, (src, s), &mut out.truncated); }
                        if dest { add(&mut out.dst, (dst, d), &mut out.truncated); }
                    }
                    Step::Placed(p) => match p.waits(written) {
                        place::Waits::Yes => out.placed[0] += 1,
                        place::Waits::ForReaders => {
                            out.placed[1] += 1;
                            add(&mut placed_dests, (p.dst, p.dst.saturating_add(p.len)), &mut out.truncated);
                        }
                        place::Waits::No => {}
                    },
                    _ => {}
                }
            }
        }
        out.placed_reader = !placed_dests.is_empty() && place::read_by(runs, placed_dests);
        // Disjoint, sorted ranges: two readers of the same address must not
        // inflate a single fetch's overlap. Repeated transfers do count twice.
        super::join_ranges(&mut out.src, []);
        super::join_ranges(&mut out.dst, []);
        out
    }

    pub(super) fn arm(self) -> Receipt {
        // Never take the mapping or line lock while holding WATCH; the relay
        // may be reporting a completed Fence with its line lock held.
        let mapping_epoch = crate::watch::changes();
        let mut projection = crate::inplace::copy_aliases::snapshot(&self.src);
        super::join_ranges(&mut projection.other, []);
        let mut source_aliases = self.src.clone();
        super::join_ranges(&mut source_aliases, projection.other.iter().copied());
        let (writers, target, landing_unknown) = super::card_steps::copy_source_frontier(&source_aliases);
        // SAFETY: read-only query; removal sentinel is not a ready producer.
        let completed = super::host().map(|h| unsafe { h.fence.GetCompletedValue() });
        let ready_us = completed.zip(target).and_then(|(done, want)| (done != u64::MAX && done >= want).then_some(0));
        let mut watch = WATCH.lock().unwrap_or_else(|e| e.into_inner());
        // Host::submit is serialized. Do not replace another observation.
        if watch.is_some() { return Receipt(false); }
        *watch = Some(Watch { operands: self, since: Instant::now(), fetches: 0, hit: [0; 3], last_hit_us: [None; 3], projection, mapping_epoch, writers, target, ready_us, landing_unknown, start_pc_us: super::compare_clock::pc_us() });
        Receipt(true)
    }
}

struct Watch {
    operands: Operands,
    since: Instant,
    fetches: usize,
    hit: [u64; 3],
    last_hit_us: [Option<u128>; 3],
    projection: crate::inplace::copy_aliases::Projection,
    mapping_epoch: u64,
    writers: [usize; 6],
    target: Option<u64>,
    ready_us: Option<u128>,
    landing_unknown: bool,
    start_pc_us: Option<i128>,
}

pub(super) fn producer_progress(completed: u64) {
    if completed == u64::MAX { return; }
    if let Some(w) = WATCH.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
        && w.ready_us.is_none() && w.target.is_some_and(|t| completed >= t) {
        w.ready_us = Some(w.since.elapsed().as_micros());
    }
}

fn overlap(ranges: &[Span], lo: usize, hi: usize) -> usize {
    if hi <= lo { return 0; }
    ranges[ranges.partition_point(|r| r.1 <= lo)..].iter().take_while(|r| r.0 < hi)
        .map(|r| r.1.min(hi) - r.0.max(lo)).sum()
}

pub(super) fn fetched(pieces: &[Landed]) {
    let mut watch = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = watch.as_mut() else { return; };
    let mut hits = [0u64; 3];
    for (s, lo, hi, _) in pieces {
        let base = s.span().0 as usize;
        for (i, spans) in [&w.operands.src, &w.operands.dst, &w.projection.other].into_iter().enumerate() {
            if let (Some(lo), Some(hi)) = (base.checked_add(*lo), base.checked_add(*hi)) {
                hits[i] = hits[i].saturating_add(overlap(spans, lo, hi) as u64);
            }
        }
    }
    w.fetches += 1;
    for (i, n) in hits.into_iter().enumerate() {
        if n > 0 { w.last_hit_us[i] = Some(w.since.elapsed().as_micros()); w.hit[i] = w.hit[i].saturating_add(n); }
    }
}

pub(super) struct Receipt(bool);
impl Receipt {
    pub(super) fn finish(mut self) {
        if !self.0 { return; }
        self.0 = false;
        let w = WATCH.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(w) = w {
            let o = w.operands;
            tracing::info!("copy source frontier: registry_covered={} registry_unknown={} alias_spans={} mapping_epoch_changed={} overlapping_writers_queued_then_landing_card_plain_opaque={:?} landing_unknown={} queued_writer_fence={:?} start_pc_us={:?} first_seen_ready_us={:?}", w.projection.observed_bytes, w.projection.unknown_bytes, w.projection.other.len(), crate::watch::changes() != w.mapping_epoch, w.writers, w.landing_unknown, w.target, w.start_pc_us, w.ready_us);
            tracing::info!("copy wait witness: deferred_src_dst_both={:?} logical_bytes={:?} placed_cpu_then_conditional={:?} placed_reader={} truncated={} direct_fetches_before_merge={} overlap_src_dst_srcalias_bytes={:?} last_hit_us={:?}", o.edges, o.bytes, o.placed, o.placed_reader, o.truncated, w.fetches, w.hit, w.last_hit_us);
        }
    }
}
impl Drop for Receipt {
    fn drop(&mut self) { if self.0 { WATCH.lock().unwrap_or_else(|e| e.into_inner()).take(); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_copy_operands_do_not_double_count_a_transfer_or_bridge_holes() {
        let mut s = vec![(20, 31), (35, 36), (12, 20), (14, 25)];
        super::super::join_ranges(&mut s, []);
        for lo in 0..40 { for hi in lo..40 {
            let n = (lo..hi).filter(|x| (12..31).contains(x) || *x == 35).count();
            assert_eq!(overlap(&s, lo, hi), n);
        }}
        let mut many = Vec::new(); let mut lost = false;
        for i in 0..LIMIT { add(&mut many, (i, i+1), &mut lost); }
        add(&mut many, (0, 1), &mut lost); assert!(!lost);
        add(&mut many, (LIMIT, LIMIT+1), &mut lost); assert!(lost);
    }
}
