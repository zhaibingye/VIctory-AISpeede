//! Exact CPU changes to one arena slot whose desired contents live in mapped staging.

use std::collections::{BTreeMap, btree_map::Entry};
use std::ops::Range;

use crate::byte_ranges::ByteRanges;

/// The caller owns the slot and must use its same CPU-readable staging slice for
/// a generation. Stage through this journal only. Hold the same memory guard over
/// observation, range discovery, freezing the bytes and associated directory/slot
/// state, and acknowledgement. A frozen packet must own its bytes, not refer to
/// staging.
pub(super) struct PageJournal {
    generation: u64,
    words: usize,
    pending: Pending,
}

enum Pending {
    Whole,
    Partial {
        originals: Originals,
        // The range union is unit-agnostic; these endpoints are dwords.
        forced: ByteRanges,
    },
}

// Compare to the last frozen *CPU* values, not to the GPU page. A net
// unchanged word can have a different, GPU-authored value on the card.
enum Originals {
    Sparse(BTreeMap<usize, u32>),
    // A transient baseline for dense changes, bounded by the page size. In
    // forced spans the baseline follows staging; no original is needed there.
    Dense { before: Box<[u32]>, changed: usize },
}

impl Originals {
    fn empty() -> Self {
        Self::Sparse(BTreeMap::new())
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Sparse(before) => before.is_empty(),
            Self::Dense { changed, .. } => *changed == 0,
        }
    }

    fn observe(&mut self, word: usize, old: u32, new: u32, forced: bool) {
        match self {
            Self::Sparse(before) if forced => {
                before.remove(&word);
            }
            Self::Sparse(before) => match before.entry(word) {
                Entry::Vacant(entry) => {
                    entry.insert(old);
                }
                Entry::Occupied(entry) if *entry.get() == new => {
                    entry.remove();
                }
                Entry::Occupied(_) => {}
            },
            Self::Dense { before, changed } => {
                let original = &mut before[word];
                let was_changed = old != *original;
                if forced {
                    *original = new;
                }
                match (was_changed, new != *original) {
                    (false, true) => *changed += 1,
                    (true, false) => *changed -= 1,
                    _ => {}
                }
            }
        }
    }

    fn bound_sparse(&mut self, staging: &[u32]) {
        let Self::Sparse(originals) = self else {
            return;
        };
        if originals.len() <= (staging.len() / 8).max(32) {
            return;
        }
        // Switch while recording, before a dense observation can build a
        // tree with one entry per dword. Restore the originals tracked so far.
        let mut before: Box<[u32]> = staging.into();
        for (&word, &original) in originals.iter() {
            before[word] = original;
        }
        *self = Self::Dense {
            before,
            changed: originals.len(),
        };
    }
}

impl PageJournal {
    /// A clean slot, with its earlier CPU values still in staging.
    pub(super) fn clean(generation: u64, words: usize) -> Self {
        Self {
            generation,
            words,
            pending: Pending::Partial {
                originals: Originals::empty(),
                forced: ByteRanges::default(),
            },
        }
    }

    /// A new owner needs the whole slot, even where its values equal the old owner's.
    pub(super) fn whole(generation: u64, words: usize) -> Self {
        Self { generation, words, pending: Pending::Whole }
    }

    /// Initialize the entire slot, which must be frozen even if all zero.
    /// `initial` and `staging` must have identical lengths.
    #[cfg(test)]
    pub(super) fn new(generation: u64, staging: &mut [u32], initial: &[u32]) -> Self {
        staging.copy_from_slice(initial);
        Self {
            generation,
            words: staging.len(),
            pending: Pending::Whole,
        }
    }

    /// Reuse the slot for a strictly newer generation of the same size. This
    /// replaces any pending changes; the caller must retire the old ownership.
    #[cfg(test)]
    pub(super) fn reset(&mut self, generation: u64, staging: &mut [u32], initial: &[u32]) -> bool {
        if generation <= self.generation
            || staging.len() != self.words
            || initial.len() != self.words
        {
            return false;
        }
        *self = Self::new(generation, staging, initial);
        true
    }

    /// Record one aligned dword observation. Force applies only to the supplied
    /// interval and survives later ordinary observations until acknowledgement.
    pub(super) fn observe(
        &mut self,
        generation: u64,
        staging: &mut [u32],
        offset_words: usize,
        source: &[u32],
        force: bool,
    ) -> bool {
        if generation != self.generation || staging.len() != self.words {
            return false;
        }
        let Some(end) = offset_words.checked_add(source.len()) else {
            return false;
        };
        if end > self.words {
            return false;
        }
        if source.is_empty() {
            return true;
        }
        let Pending::Partial { originals, forced } = &mut self.pending else {
            staging[offset_words..end].copy_from_slice(source);
            return true;
        };

        if force {
            forced.insert(offset_words, end);
            if forced.contains(0, self.words) {
                staging[offset_words..end].copy_from_slice(source);
                self.pending = Pending::Whole;
                return true;
            }
        }
        for (word, &new) in (offset_words..end).zip(source) {
            let old = staging[word];
            if old == new && !force {
                continue;
            }
            originals.observe(word, old, new, force || forced.contains(word, word + 1));
            staging[word] = new;
            originals.bound_sparse(staging);
        }
        // A complete reversion may never have anything to publish. Release
        // the transient allocation now, rather than waiting for acknowledgement.
        if originals.is_empty() {
            *originals = Originals::empty();
        }
        true
    }

    /// Discover the minimal ordered union, without consuming anything. If
    /// freezing fails, leave the journal alone and retry against current staging.
    pub(super) fn ranges(&self, generation: u64, staging: &[u32]) -> Option<Vec<Range<usize>>> {
        if generation != self.generation || staging.len() != self.words {
            return None;
        }
        Some(match &self.pending {
            Pending::Whole => (self.words != 0)
                .then_some(0..self.words)
                .into_iter()
                .collect(),
            Pending::Partial { originals, forced } => match originals {
                Originals::Sparse(before) => union(before.keys().copied(), forced),
                Originals::Dense { before, .. } => union(
                    before
                        .iter()
                        .zip(staging)
                        .enumerate()
                        .filter_map(|(word, (old, new))| (old != new).then_some(word)),
                    forced,
                ),
            },
        })
    }

    /// Form an owned, ordered packet and acknowledge it as one operation.
    /// Keep the arena and directory guard for this entire call. The closure
    /// must retain all bytes and mappings it will use; do not return success
    /// for a mutable staging reference or a partial packet. An allocation
    /// failure before submission permits retry; a failure after commands
    /// were submitted with uncertain completion does not.
    #[cfg(test)]
    pub(super) fn try_freeze<T, E>(
        &mut self,
        generation: u64,
        staging: &[u32],
        make: impl FnOnce(&[Range<usize>]) -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let Some(ranges) = self.ranges(generation, staging) else {
            return Ok(None);
        };
        let frozen = make(&ranges)?;
        self.published(generation);
        Ok(Some(frozen))
    }

    /// Call only after a successful frozen commit for this generation, and
    /// before making another observation. A generation identifies ownership,
    /// not a snapshot: it cannot be used to acknowledge an older freeze.
    #[cfg(test)]
    fn published(&mut self, generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        self.pending = Pending::Partial {
            originals: Originals::empty(),
            forced: ByteRanges::default(),
        };
        true
    }
}

fn union(changed: impl Iterator<Item = usize>, forced: &ByteRanges) -> Vec<Range<usize>> {
    fn append(out: &mut Vec<Range<usize>>, start: usize, end: usize) {
        if let Some(last) = out.last_mut()
            && start <= last.end
        {
            last.end = end.max(last.end);
            return;
        }
        out.push(start..end);
    }

    let mut out = Vec::new();
    let mut forced = forced.iter().peekable();
    for word in changed {
        while let Some((start, end)) = forced.next_if(|&(start, _)| start <= word) {
            append(&mut out, start, end);
        }
        append(&mut out, word, word + 1);
    }
    for (start, end) in forced {
        append(&mut out, start, end);
    }
    out
}

#[cfg(test)]
#[path = "arena_source_native.rs"]
mod native;

#[cfg(test)]
mod tests {
    use super::*;
    use std::slice::from_ref;

    #[test]
    fn slot_initialization_and_new_generation_force_all_words_including_zero() {
        let mut staging = [13; 4];
        let mut journal = PageJournal::new(10, &mut staging, &[0, 1, 0, 0]);
        assert_eq!(staging, [0, 1, 0, 0]);
        assert_eq!(journal.ranges(10, &staging).unwrap(), from_ref(&(0..4)));
        assert!(journal.published(10));
        assert!(journal.observe(10, &mut staging, 3, &[3], false));

        assert!(journal.reset(12, &mut staging, &[0; 4]));
        assert_eq!(staging, [0; 4]);
        assert!(!journal.published(10));
        assert!(journal.observe(12, &mut staging, 1, &[4], false));
        assert!(journal.observe(12, &mut staging, 1, &[0], false));
        assert_eq!(journal.ranges(12, &staging).unwrap(), from_ref(&(0..4)));
        assert!(journal.published(12));
        assert!(journal.ranges(12, &staging).unwrap().is_empty());
    }

    #[test]
    fn invalid_inputs_never_partially_mutate_staging_or_the_pending_ranges() {
        let mut staging = [0; 8];
        let mut journal = PageJournal::new(7, &mut staging, &[1; 8]);
        assert!(journal.published(7));
        assert!(journal.observe(7, &mut staging, 2, &[3], false));
        assert!(journal.observe(7, &mut staging, 8, &[], true));
        assert!(!journal.observe(7, &mut staging, 9, &[], false));
        assert!(!journal.observe(7, &mut staging, 7, &[9, 9], true));
        assert!(!journal.observe(7, &mut staging, usize::MAX, &[9], true));
        assert!(!journal.observe(7, &mut staging[..7], 2, &[9], true));
        assert!(!journal.observe(8, &mut staging, 2, &[9], true));
        assert!(!journal.reset(6, &mut staging, &[9; 8]));
        assert!(!journal.reset(7, &mut staging, &[9; 8]));
        assert!(!journal.reset(8, &mut staging, &[9; 7]));
        assert!(!journal.reset(8, &mut staging[..7], &[9; 7]));
        assert!(!journal.published(6));
        assert!(!journal.published(8));
        assert_eq!(journal.ranges(7, &staging[..7]), None);
        assert_eq!(journal.ranges(6, &staging), None);
        assert_eq!(journal.ranges(8, &staging), None);
        assert_eq!(staging, [1, 1, 3, 1, 1, 1, 1, 1]);
        assert_eq!(journal.ranges(7, &staging).unwrap(), from_ref(&(2..3)));
    }

    #[test]
    fn exact_changes_can_be_retried_and_cancel_against_the_last_frozen_values() {
        let mut staging = [0; 8];
        let mut journal = PageJournal::new(1, &mut staging, &[0; 8]);
        assert!(journal.published(1));
        assert!(journal.observe(1, &mut staging, 0, &[1, 1, 0, 2], false));
        let ranges = journal.ranges(1, &staging).unwrap();
        assert_eq!(ranges, [0..2, 3..4]);
        // No acknowledgement: the failed freeze must not consume the ranges.
        assert_eq!(journal.ranges(1, &staging).unwrap(), ranges);
        assert!(journal.observe(1, &mut staging, 1, &[0, 5, 2, 6], false));
        assert_eq!(journal.ranges(1, &staging).unwrap(), [0..1, 2..5]);
        assert!(journal.published(1));
        assert!(journal.observe(1, &mut staging, 2, &[0, 2], false));
        assert!(journal.observe(1, &mut staging, 4, &[6], false));
        assert_eq!(journal.ranges(1, &staging).unwrap(), from_ref(&(2..3)));
        assert!(journal.observe(1, &mut staging, 2, &[5], false));
        assert!(journal.ranges(1, &staging).unwrap().is_empty());
    }

    #[test]
    fn force_survives_reversion_without_marking_equal_words_outside_the_force() {
        let mut staging = [0; 12];
        let mut journal = PageJournal::new(1, &mut staging, &[7; 12]);
        assert!(journal.published(1));
        assert!(journal.observe(1, &mut staging, 8, &[7], true));
        assert!(journal.observe(1, &mut staging, 2, &[7, 7], true));
        assert!(journal.observe(1, &mut staging, 3, &[9, 9, 9, 7, 7], false));
        assert_eq!(journal.ranges(1, &staging).unwrap(), [2..6, 8..9]);
        assert!(journal.observe(1, &mut staging, 5, &[9, 7], true));
        assert!(journal.observe(1, &mut staging, 3, &[7, 7, 7, 7, 7], false));
        assert_eq!(journal.ranges(1, &staging).unwrap(), [2..4, 5..7, 8..9]);
        assert!(journal.observe(1, &mut staging, 4, &[8, 7, 7, 8], false));
        assert_eq!(journal.ranges(1, &staging).unwrap(), from_ref(&(2..9)));
        assert!(journal.published(1));
        assert!(journal.ranges(1, &staging).unwrap().is_empty());

        assert!(journal.observe(1, &mut staging, 6, &[7; 6], true));
        assert!(journal.observe(1, &mut staging, 0, &[7; 6], true));
        assert!(journal.observe(1, &mut staging, 1, &[8], false));
        assert_eq!(journal.ranges(1, &staging).unwrap(), from_ref(&(0..12)));
        assert_eq!(staging[1], 8);
    }

    #[test]
    fn dense_baseline_is_exact_and_dropped_when_no_originals_are_needed() {
        let initial: Vec<u32> = (0..256).collect();
        let mut staging = vec![0; initial.len()];
        let mut journal = PageJournal::new(1, &mut staging, &initial);
        assert!(journal.published(1));
        assert!(journal.observe(1, &mut staging, 0, &[999; 256], false));
        assert!(matches!(
            journal.pending,
            Pending::Partial {
                originals: Originals::Dense { .. },
                ..
            }
        ));
        assert!(journal.observe(1, &mut staging, 8, &initial[8..24], false));
        assert!(journal.observe(1, &mut staging, 10, &initial[10..16], true));
        assert!(journal.observe(1, &mut staging, 100, &[999; 4], true));
        assert_eq!(
            journal.ranges(1, &staging).unwrap(),
            [0..8, 10..16, 24..256]
        );
        assert!(journal.observe(1, &mut staging, 0, &initial, false));
        assert_eq!(journal.ranges(1, &staging).unwrap(), [10..16, 100..104]);
        assert!(matches!(
            &journal.pending,
            Pending::Partial { originals: Originals::Sparse(before), .. } if before.is_empty()
        ));
        assert!(journal.published(1));
        assert!(journal.ranges(1, &staging).unwrap().is_empty());
    }
}
