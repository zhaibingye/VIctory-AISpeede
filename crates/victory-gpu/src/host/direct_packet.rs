//! Exact buffer-to-buffer copies for one direct-queue readback. Identity is
//! that of the source Shadow, not the guest address to which it will be merged.

pub(super) struct Region {
    /// Index into the original pieces, used only to select the source Shadow.
    /// The union `[lo, hi)` can extend beyond this representative piece.
    pub source: usize,
    pub lo: usize,
    pub hi: usize,
    pub dst: u64,
}

pub(super) struct Packet {
    /// Maximal runs in (Shadow identity, source offset) order, tightly packed.
    pub regions: Vec<Region>,
    /// Start of each original piece in the packet, in the caller's merge order.
    pub offsets: Vec<u64>,
    pub bytes: u64,
}

/// An empty input needs no copies. A supplied piece must have `lo < hi`;
/// reject the entire plan rather than publishing a partial offset table.
/// O(n log n) time and O(n) metadata, independent of the number of bytes.
pub(super) fn plan(pieces: impl IntoIterator<Item = (u64, usize, usize)>) -> Option<Packet> {
    let pieces = pieces.into_iter();
    let mut ordered = Vec::new();
    ordered.try_reserve_exact(pieces.size_hint().0).ok()?;
    for (owner, lo, hi) in pieces {
        if lo >= hi {
            return None;
        }
        let source = ordered.len();
        ordered.try_reserve(1).ok()?;
        ordered.push((owner, lo, hi, source));
    }
    ordered.sort_unstable(); // original index breaks ties without a stable-sort allocation

    let mut offsets = Vec::new();
    offsets.try_reserve_exact(ordered.len()).ok()?;
    offsets.resize(ordered.len(), 0);
    let mut regions = Vec::new();
    let mut bytes = 0u64;
    let mut ordered = ordered.into_iter().peekable();
    while let Some((owner, lo, mut hi, source)) = ordered.next() {
        let dst = bytes;
        let packet_at = |at: usize| dst.checked_add(u64::try_from(at.checked_sub(lo)?).ok()?);
        offsets[source] = dst;
        // Later starts cannot move `lo`. Extending the right edge therefore
        // never invalidates a piece offset already assigned within this run.
        while let Some((_, start, end, index)) =
            ordered.next_if(|&(next, start, ..)| next == owner && start <= hi)
        {
            offsets[index] = packet_at(start)?;
            hi = hi.max(end);
        }
        bytes = packet_at(hi)?;
        regions.try_reserve(1).ok()?;
        regions.push(Region {
            source,
            lo,
            hi,
            dst,
        });
    }
    Some(Packet {
        regions,
        offsets,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    type Piece = (u64, usize, usize);

    // Canonical packet contents by *individual* (owner, byte) identity. No
    // interval merging or use of the planner's region boundaries in the oracle.
    fn check(pieces: &[Piece]) -> Packet {
        let expected: Vec<_> = pieces
            .iter()
            .flat_map(|&(owner, lo, hi)| (lo..hi).map(move |at| (owner, at)))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let packet = plan(pieces.iter().copied()).unwrap();
        assert_eq!(packet.bytes, expected.len() as u64);
        let mut copied = 0;
        let mut last_end = None;
        for r in &packet.regions {
            let owner = pieces[r.source].0;
            assert!(r.lo < r.hi);
            assert_ne!(last_end, Some((owner, r.lo)), "adjacent copies not joined");
            assert_eq!(r.dst, copied as u64);
            for at in r.lo..r.hi {
                assert_eq!(expected[copied], (owner, at));
                copied += 1;
            }
            last_end = Some((owner, r.hi));
        }
        assert_eq!(copied, expected.len());
        assert_eq!(packet.offsets.len(), pieces.len());
        for (&(owner, lo, hi), &dst) in pieces.iter().zip(&packet.offsets) {
            let dst = usize::try_from(dst).unwrap();
            for (i, at) in (lo..hi).enumerate() {
                assert_eq!(expected[dst + i], (owner, at));
            }
        }
        packet
    }

    #[test]
    fn empty_input_is_a_noop_but_invalid_pieces_reject_the_whole_plan() {
        check(&[]);
        assert!(plan([(1, 0, 2), (2, 7, 7)]).is_none());
        assert!(plan([(1, 0, 2), (2, 7, 6)]).is_none());
    }

    #[test]
    fn every_ordered_triple_of_small_ranges_matches_the_bytewise_oracle() {
        let mut ranges = Vec::new();
        for owner in [0, u64::MAX] {
            for lo in 0..4 {
                for hi in lo + 1..=4 {
                    ranges.push((owner, lo, hi));
                }
            }
        }
        for &a in &ranges {
            for &b in &ranges {
                for &c in &ranges {
                    check(&[a, b, c]);
                }
            }
        }
    }

    #[test]
    fn split_and_repeated_a_after_aliased_b_still_lands_in_input_order() {
        // B starts two guest bytes after A. Copy order is immaterial, but
        // applying the unions instead of the original pieces would let B win.
        let sources: [&[u8]; 2] = [b"012345678", b"abcdef"];
        let pieces = [(0, 1, 5), (1, 0, 6), (0, 6, 9), (0, 4, 7), (0, 6, 9)];
        let packet = check(&pieces);
        let mut readback = vec![0; packet.bytes as usize];
        for r in packet.regions {
            let owner = pieces[r.source].0 as usize;
            readback[r.dst as usize..][..r.hi - r.lo].copy_from_slice(&sources[owner][r.lo..r.hi]);
        }
        let mut guest = [b'.'; 9];
        for ((owner, lo, hi), dst) in pieces.into_iter().zip(packet.offsets) {
            let base = [0, 2][owner as usize];
            guest[base + lo..base + hi].copy_from_slice(&readback[dst as usize..][..hi - lo]);
        }
        assert_eq!(&guest, b".1ab45678");
    }

    #[test]
    fn unaligned_tails_single_byte_hole_and_max_endpoint() {
        let m = usize::MAX;
        check(&[
            (7, m - 1, m),
            (7, 65_535, 65_539),
            (7, m - 5, m - 2),
            (8, m - 2, m),
            (7, 65_533, 65_535),
        ]);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn maximum_packet_and_overflow_count_only_unique_bytes() {
        let m = usize::MAX;
        let packet = plan([(4, m - 1, m), (4, 0, m), (4, 1, m)]).unwrap();
        assert_eq!(packet.bytes, u64::MAX);
        assert_eq!(packet.offsets, [u64::MAX - 1, 0, 1]);
        assert_eq!(packet.regions.len(), 1);

        // Both the source offset and the packet offset of the final run are
        // near MAX. Only the displacement within that run is added to dst.
        let packet = plan([(4, 0, m - 5), (5, m - 5, m), (5, m - 1, m)]).unwrap();
        assert_eq!(packet.bytes, u64::MAX);
        assert_eq!(packet.offsets, [0, u64::MAX - 5, u64::MAX - 1]);
        assert!(plan([(4, 0, m), (5, m - 1, m)]).is_none());
    }

    #[test]
    fn more_than_64k_disjoint_pieces_keep_full_indices() {
        let n = (1 << 16) + 3;
        let pieces: Vec<_> = (0..n).rev().map(|i| (0, 2 * i, 2 * i + 1)).collect();
        let packet = check(&pieces);
        assert_eq!(packet.regions.len(), n);
        assert_eq!(packet.regions[0].source, n - 1);
    }
}
