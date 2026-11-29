//! Frame-local accounting of *observations*, not a tracker of memory validity.
//! Every completed transfer contributes its full length, even if it overlaps a
//! previous transfer. Uninstrumented reads/writes are invisible to this ledger.

use std::collections::BTreeMap;
use std::fmt::Write;

const BLOCK: usize = 64 * 1024;
const MAX_PIECES: usize = 8192;
const MAX_OWNERS: usize = 512;
const TOP: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum Use {
    CpuCopy,
    CpuFill,
    Refresh,
    GpuDeclaredWrite,
    Upload,
    Refetch,
}

#[derive(Default)]
struct Counts {
    transfers: u128,
    bytes: u128,
    by_use: [u128; 6],
    cross_owner: u128, // subset of by_use; requires two known, different owners
    unknown: u128,     // subset of unresolved; no longer tracked
}

impl Counts {
    fn unresolved(&self) -> u128 {
        self.bytes - self.by_use.iter().sum::<u128>()
    }

    fn add(&mut self, row: &Self) {
        self.transfers += row.transfers;
        self.bytes += row.bytes;
        for (sum, part) in self.by_use.iter_mut().zip(row.by_use) {
            *sum += part;
        }
        self.cross_owner += row.cross_owner;
        self.unknown += row.unknown;
    }

    fn report(&self, out: &mut String) {
        let [copy, fill, refresh, write, upload, refetch] = self.by_use;
        write!(out, "transfers={} fetched_bytes={} cpu_copy={copy} cpu_fill={fill} refresh={refresh} gpu_declared_write={write} upload={upload} refetch={refetch} unresolved={} unknown_of_unresolved={} cross_owner_of_classified={}",
            self.transfers, self.bytes, self.unresolved(), self.unknown, self.cross_owner).unwrap();
    }
}

#[derive(Clone, Copy)]
struct Piece {
    producer: usize, // dense ordinal, never log the input owner key
    from: usize,
    to: usize,
}

#[derive(Default)]
pub(super) struct Ledger {
    ids: BTreeMap<u64, usize>,
    owners: Vec<Counts>,
    other: Counts,
    blocks: BTreeMap<usize, Vec<Piece>>,
    pieces: usize,
    bytes: u128,
    overflow: bool,
}

impl Ledger {
    /// Record [base + lo, base + hi) *after* the copyback merge. The caller
    /// observes Refetch separately, before inserting this new producer.
    pub(super) fn fetched(&mut self, owner: u64, base: usize, lo: usize, hi: usize) {
        if lo >= hi || self.overflow {
            return;
        }
        let bytes = (hi - lo) as u128;
        // All other counters are subsets of this denominator (each transfer
        // is nonempty). If even u128 cannot represent it, freeze the prefix
        // and explicitly invalidate the full-frame denominator in the report.
        let Some(total) = self.bytes.checked_add(bytes) else {
            self.overflow = true;
            return;
        };
        self.bytes = total;
        let id = if let Some(&id) = self.ids.get(&owner) {
            id
        } else if self.owners.len() < MAX_OWNERS {
            let id = self.owners.len();
            self.ids.insert(owner, id);
            self.owners.push(Counts::default());
            id
        } else {
            self.other.transfers += 1;
            self.other.bytes += bytes;
            self.other.unknown += bytes;
            return;
        };
        let row = &mut self.owners[id];
        row.transfers += 1;
        row.bytes += bytes;
        let Some(to) = base.checked_add(hi) else {
            row.unknown += bytes;
            return;
        };
        let mut from = base + lo;
        let first = from / BLOCK;
        let last = (to - 1) / BLOCK;
        let n = last - first + 1;
        if n > MAX_PIECES - self.pieces {
            row.unknown += bytes;
            return;
        }
        self.pieces += n;
        for block in first..=last {
            let end = to.min((block * BLOCK).saturating_add(BLOCK));
            self.blocks.entry(block).or_default().push(Piece {
                producer: id,
                from,
                to: end,
            });
            from = end;
        }
    }

    /// Observe a half-open absolute guest range. Search only *occupied*
    /// blocks, even for an observation spanning the entire address space.
    pub(super) fn observe(&mut self, kind: Use, owner: Option<u64>, from: usize, to: usize) {
        if from >= to || self.overflow {
            return;
        }
        let observer = owner.and_then(|key| self.ids.get(&key).copied());
        let mut empty = Vec::new();
        for (&block, bucket) in self.blocks.range_mut(from / BLOCK..=(to - 1) / BLOCK) {
            // Walk backwards: swap_remove can move an already-visited piece
            // or a newly split tail, neither of which needs another visit.
            for i in (0..bucket.len()).rev() {
                let p = bucket[i];
                let lo = from.max(p.from);
                let hi = to.min(p.to);
                if lo >= hi {
                    continue;
                }
                let row = &mut self.owners[p.producer];
                let bytes = (hi - lo) as u128;
                row.by_use[kind as usize] += bytes;
                if owner.is_some() && observer != Some(p.producer) {
                    row.cross_owner += bytes;
                }
                match (p.from < lo, hi < p.to) {
                    (false, false) => {
                        bucket.swap_remove(i);
                        self.pieces -= 1;
                    }
                    (false, true) => bucket[i].from = hi,
                    (true, false) => bucket[i].to = lo,
                    (true, true) => {
                        bucket[i].to = lo;
                        if self.pieces < MAX_PIECES {
                            bucket.push(Piece { from: hi, ..p });
                            self.pieces += 1;
                        } else {
                            // Don't allow a later event to claim this tail.
                            row.unknown += (p.to - hi) as u128;
                        }
                    }
                }
            }
            if bucket.is_empty() {
                empty.push(block);
            } else if bucket.capacity() / 4 > bucket.len() {
                // A few live pieces must not pin a formerly full bucket in
                // every block. Hysteresis amortizes resizing on removal.
                bucket.shrink_to_fit();
            }
        }
        for block in empty {
            self.blocks.remove(&block);
        }
    }

    pub(super) fn ordinal(&self, owner: u64) -> Option<usize> { self.ids.get(&owner).copied() }

    pub(super) fn summary(&self) -> String {
        let mut total = Counts::default();
        total.add(&self.other);
        for row in &self.owners {
            total.add(row);
        }
        let mut out =
            String::from("first observed overlaps only (bytes; not evidence safe to skip); total ");
        if self.overflow {
            out.push_str("COUNTER_OVERFLOW prefix only, full denominator unknown; ");
        }
        total.report(&mut out);
        let mut ranked: Vec<_> = self.owners.iter().enumerate().collect();
        ranked.sort_unstable_by_key(|(id, row)| (std::cmp::Reverse(row.bytes), *id));
        for (id, row) in ranked.into_iter().take(TOP) {
            write!(out, "; owner#{id} ").unwrap();
            row.report(&mut out);
        }
        if self.other.transfers != 0 {
            out.push_str("; owners beyond cap ");
            self.other.report(&mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_cross_shadow_with_gap_and_unresolved_tails() {
        let mut l = Ledger::default();
        l.fetched(17, BLOCK - 4, 1, 9); // 3 bytes in one block, 5 in the next
        l.fetched(83, BLOCK, 7, 13);
        l.observe(Use::CpuCopy, Some(83), BLOCK - 1, BLOCK + 10);
        l.observe(Use::CpuFill, None, BLOCK + 9, BLOCK + 12);
        l.observe(Use::Upload, Some(17), BLOCK - 2, BLOCK + 2);
        let a = &l.owners[0];
        let b = &l.owners[1];
        assert_eq!(
            (a.by_use, a.cross_owner, a.unresolved()),
            ([6, 0, 0, 0, 1, 0], 6, 1)
        );
        assert_eq!(
            (b.by_use, b.cross_owner, b.unresolved()),
            ([3, 2, 0, 0, 0, 0], 0, 1)
        );
        assert!(l
            .summary()
            .contains("total transfers=2 fetched_bytes=14 cpu_copy=9 cpu_fill=2"));
    }

    #[test]
    fn refetch_is_an_explicit_event_not_an_insertion_side_effect() {
        let mut l = Ledger::default();
        l.fetched(1, 20, 0, 10);
        l.fetched(2, 20, 0, 10);
        l.observe(Use::Refetch, Some(1), 23, 27);
        l.fetched(1, 10, 13, 17);
        l.observe(Use::Refresh, None, 0, usize::MAX);
        assert_eq!(l.owners[0].by_use, [0, 0, 10, 0, 0, 4]);
        assert_eq!(l.owners[1].by_use, [0, 0, 6, 0, 0, 4]);
        assert_eq!(l.owners[1].cross_owner, 4);
        assert!(l.blocks.is_empty());
    }

    #[test]
    fn metadata_exhaustion_preserves_denominator_and_never_relabels_lost_bytes() {
        let mut l = Ledger::default();
        for _ in 0..MAX_PIECES {
            l.fetched(1, 0, 0, 3);
        }
        l.fetched(1, 0, 0, usize::MAX);
        l.observe(Use::CpuFill, Some(1), 1, 2); // mid-split at capacity
        l.observe(Use::GpuDeclaredWrite, Some(2), 0, usize::MAX);
        let row = &l.owners[0];
        let n = MAX_PIECES as u128;
        assert_eq!(row.bytes, n * 3 + usize::MAX as u128);
        assert_eq!(row.by_use, [0, n, 0, n, 0, 0]);
        assert_eq!(row.cross_owner, n);
        assert_eq!(row.unknown, n + usize::MAX as u128);
        assert_eq!(row.unresolved(), row.unknown);
        assert_eq!(l.pieces, 0);
    }

    #[test]
    fn owner_and_address_limits_are_visible_in_summary() {
        let mut l = Ledger::default();
        l.fetched(123456, usize::MAX - 9, 0, 10); // unrepresentable end
        for key in 1..MAX_OWNERS {
            l.fetched(key as u64, 0, 0, 1);
        }
        l.fetched(999999, usize::MAX - 1, 0, 1); // owner table full
        l.fetched(123456, usize::MAX - 1, 0, 1); // valid final block
        l.observe(Use::Upload, Some(999999), usize::MAX - 1, usize::MAX);
        assert_eq!(l.owners[0].unknown, 10);
        assert_eq!(l.owners[0].cross_owner, 1);
        assert_eq!(l.other.unknown, 1);
        let s = l.summary();
        assert!(s.contains("owner#0 transfers=2 fetched_bytes=11"));
        assert!(s.contains("owners beyond cap transfers=1 fetched_bytes=1"));
        assert!(!s.contains("123456") && !s.contains("999999"));
    }

    #[test]
    fn counter_overflow_explicitly_invalidates_frame_denominator() {
        let mut l = Ledger::default();
        l.bytes = u128::MAX;
        l.other.bytes = l.bytes;
        l.other.unknown = l.bytes;
        l.fetched(1, 0, 0, 1);
        assert!(l.summary().contains("full denominator unknown"));
    }
}
