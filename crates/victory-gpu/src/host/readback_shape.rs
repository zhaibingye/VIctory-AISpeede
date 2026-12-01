//! Candidate payload sizes for *completed* readback pieces, not a transport.
//! Assume both ends already know each piece's original offset and length. Model
//! each policy on its own, without borrowing bytes or metadata from other pieces.
//! Only complete groups aligned relative to resource offset zero participate.
//! If there are none, send the piece verbatim. Otherwise a one-byte selector
//! precedes either the raw piece or a strictly shorter candidate body:
//!
//! - Uniform256: raw prefix, bitmap (one bit per full block, rounded to bytes),
//!   then four verbatim bytes per uniform block or 256 per other block, raw tail.
//! - Lanes32: raw prefix, then 32-dword groups, raw tail. Each group starts with
//!   a width byte. For packed groups this is followed by a little-endian u32
//!   minimum and 32 packed unsigned deltas; a raw tag instead precedes 128 bytes.
//!
//! These byte streams are self-delimiting given the original piece descriptors;
//! there is no free per-piece raw fallback signal. No bus alignment, GPU work,
//! synchronization or latency is modeled. No source data is retained.
#![cfg(any(feature = "consumer-audit", test))]

const BLOCK: usize = 256;
const LANES: usize = 32;
const WORD: usize = 4;
const GROUP: usize = LANES * WORD;

fn full_groups<const N: usize>(offset: usize, bytes: &[u8]) -> &[[u8; N]] {
    // Only the phase matters. Never form offset + len or align offset upward.
    let prefix = ((N - offset % N) % N).min(bytes.len());
    bytes[prefix..].as_chunks::<N>().0
}

fn uniform_size(offset: usize, bytes: &[u8]) -> u128 {
    let raw = bytes.len() as u128;
    let blocks = full_groups::<BLOCK>(offset, bytes);
    if blocks.is_empty() {
        return raw;
    }
    // Equality after shifting by one word means that *every* word equals
    // the first, even if none of the four bytes in that word are the same.
    let repeated = blocks
        .iter()
        .filter(|b| b[WORD..] == b[..BLOCK - WORD])
        .count();
    let body = raw - repeated as u128 * (BLOCK - WORD) as u128 + blocks.len().div_ceil(8) as u128;
    1 + body.min(raw)
}

fn lane_size(offset: usize, bytes: &[u8]) -> u128 {
    let raw = bytes.len() as u128;
    let groups = full_groups::<GROUP>(offset, bytes);
    if groups.is_empty() {
        return raw;
    }
    let mut body = raw + groups.len() as u128; // include each width/raw tag
    for group in groups {
        let (mut lo, mut hi) = (u32::MAX, u32::MIN);
        for &word in group.as_chunks::<WORD>().0 {
            let v = u32::from_le_bytes(word);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        let width = (u32::BITS - (hi - lo).leading_zeros()) as usize;
        let packed = WORD + LANES * width / 8;
        body -= GROUP.saturating_sub(packed) as u128; // otherwise raw group
    }
    1 + body.min(raw)
}

#[derive(Default)]
pub(super) struct Shape {
    raw: u128,
    uniform: u128,
    lanes: u128,
    overflow: bool,
}

impl Shape {
    /// Record exactly this immutable piece (offset is relative to its resource).
    pub(super) fn record(&mut self, offset: usize, bytes: &[u8]) {
        if self.overflow {
            return;
        }
        // Each piece size plus its framing fits in u128 on our usize targets.
        // Aggregate atomically: preserve a consistent prefix if *any* sum fails.
        match (
            self.raw.checked_add(bytes.len() as u128),
            self.uniform.checked_add(uniform_size(offset, bytes)),
            self.lanes.checked_add(lane_size(offset, bytes)),
        ) {
            (Some(raw), Some(uniform), Some(lanes)) => {
                self.raw = raw;
                self.uniform = uniform;
                self.lanes = lanes;
            }
            _ => self.overflow = true,
        }
    }

    pub(super) fn include(&mut self, other: &Self) {
        if self.overflow { return; }
        if let (Some(raw), Some(uniform), Some(lanes)) = (self.raw.checked_add(other.raw), self.uniform.checked_add(other.uniform), self.lanes.checked_add(other.lanes)) {
            (self.raw, self.uniform, self.lanes) = (raw, uniform, lanes);
            self.overflow = other.overflow;
        } else { self.overflow = true; }
    }

    /// Feasible saved fraction = max(raw - encoded, 0) / raw for that policy
    /// over the sample, not the sum of the best result for each piece or codec.
    pub(super) fn summary(&self) -> String {
        let fraction = |encoded| {
            if self.raw == 0 {
                0.0
            } else {
                self.raw.saturating_sub(encoded) as f64 / self.raw as f64
            }
        };
        let scope = if self.overflow {
            "COUNTER_OVERFLOW prefix only; "
        } else {
            ""
        };
        format!(
            "{scope}lossless payload candidates (transfer savings ceiling before GPU work/sync, not runtime): \
             raw_bytes={} uniform256_encoded_bytes={} uniform256_feasible_saved_fraction={:.6} \
             lanes32_encoded_bytes={} lanes32_feasible_saved_fraction={:.6}",
            self.raw,
            self.uniform,
            fraction(self.uniform),
            self.lanes,
            fraction(self.lanes)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test-only wire examples. Encode synthetic inputs, decode using *only*
    // the wire bytes and ordinary piece geometry, and check both actual lengths
    // against the independently calculated counts in Shape.
    #[derive(Clone, Copy)]
    enum Policy {
        Uniform,
        Lanes,
    }
    use Policy::{Lanes, Uniform};

    fn geometry(policy: Policy, offset: usize, len: usize) -> (usize, usize, usize) {
        let n = match policy {
            Uniform => BLOCK,
            Lanes => GROUP,
        };
        let prefix = (offset.wrapping_neg() & (n - 1)).min(len);
        (prefix, (len - prefix) / n, n)
    }

    fn encode(policy: Policy, offset: usize, src: &[u8]) -> Vec<u8> {
        let (prefix, count, n) = geometry(policy, offset, src.len());
        if count == 0 {
            return src.to_vec();
        }
        let mut wire = vec![1];
        wire.extend_from_slice(&src[..prefix]);
        let bitmap = wire.len();
        if matches!(policy, Uniform) {
            wire.resize(bitmap + count.div_ceil(8), 0);
        }
        for (i, block) in src[prefix..].chunks_exact(n).enumerate() {
            match policy {
                Uniform => {
                    if block.chunks_exact(4).all(|w| w == &block[..4]) {
                        wire[bitmap + i / 8] |= 1 << (i % 8);
                        wire.extend_from_slice(&block[..4]);
                    } else {
                        wire.extend_from_slice(block);
                    }
                }
                Lanes => {
                    let words = block
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .map(u32::from_le_bytes);
                    let base = words.clone().min().unwrap();
                    let deltas = words.map(|v| v - base);
                    let width = deltas
                        .clone()
                        .max()
                        .unwrap()
                        .checked_ilog2()
                        .map_or(0, |b| b + 1);
                    if width >= 31 {
                        wire.push(32);
                        wire.extend_from_slice(block);
                    } else {
                        wire.push(width as u8);
                        wire.extend_from_slice(&base.to_le_bytes());
                        let payload = wire.len();
                        wire.resize(payload + 4 * width as usize, 0);
                        for (lane, delta) in deltas.enumerate() {
                            for bit in 0..width {
                                let pos = lane * width as usize + bit as usize;
                                wire[payload + pos / 8] |=
                                    (((delta >> bit) & 1) as u8) << (pos % 8);
                            }
                        }
                    }
                }
            }
        }
        wire.extend_from_slice(&src[prefix + count * n..]);
        if wire.len() > src.len() {
            // candidate body >= raw
            wire.clear();
            wire.push(0);
            wire.extend_from_slice(src);
        }
        wire
    }

    fn decode(policy: Policy, offset: usize, len: usize, mut wire: &[u8]) -> Vec<u8> {
        fn take<'a>(wire: &mut &'a [u8], n: usize) -> &'a [u8] {
            wire.split_off(..n).unwrap()
        }
        let (prefix, count, n) = geometry(policy, offset, len);
        if count == 0 || take(&mut wire, 1)[0] == 0 {
            assert_eq!(wire.len(), len);
            return wire.to_vec();
        }
        let mut out = take(&mut wire, prefix).to_vec();
        let bitmap = if matches!(policy, Uniform) {
            take(&mut wire, count.div_ceil(8))
        } else {
            &[]
        };
        for i in 0..count {
            match policy {
                Uniform if bitmap[i / 8] & (1 << (i % 8)) != 0 => {
                    let word = take(&mut wire, 4);
                    for _ in 0..BLOCK / 4 {
                        out.extend_from_slice(word);
                    }
                }
                Uniform => out.extend_from_slice(take(&mut wire, n)),
                Lanes => {
                    let width = take(&mut wire, 1)[0] as usize;
                    if width == 32 {
                        out.extend_from_slice(take(&mut wire, n));
                        continue;
                    }
                    let base = u32::from_le_bytes(take(&mut wire, 4).try_into().unwrap());
                    let data = take(&mut wire, 4 * width);
                    for lane in 0..LANES {
                        let mut delta = 0u32;
                        for bit in 0..width {
                            let pos = lane * width + bit;
                            delta |= u32::from((data[pos / 8] >> (pos % 8)) & 1) << bit;
                        }
                        out.extend_from_slice(&base.checked_add(delta).unwrap().to_le_bytes());
                    }
                }
            }
        }
        assert_eq!(wire.len(), len - prefix - count * n);
        out.extend_from_slice(wire);
        out
    }

    fn checked_piece(offset: usize, src: &[u8]) -> Shape {
        let mut s = Shape::default();
        s.record(offset, src);
        assert_eq!(s.raw, src.len() as u128);
        for (policy, size) in [(Uniform, s.uniform), (Lanes, s.lanes)] {
            let wire = encode(policy, offset, src);
            assert_eq!(wire.len() as u128, size);
            assert_eq!(decode(policy, offset, src.len(), &wire), src);
        }
        s
    }

    #[test]
    fn nonzero_repeated_words_raw_neighbors_and_two_bitmap_bytes() {
        let mut src = vec![6, 2, 7]; // offset 253: three bytes before the first full block
        for i in 0..9 {
            for j in 0..64 {
                let word = match i {
                    0 => 0xfedc_ba98u32,
                    8 => 0,
                    _ if j % 2 == 0 => u32::MAX,
                    _ => 0,
                };
                src.extend_from_slice(&word.to_le_bytes());
            }
        }
        src.extend_from_slice(&[41; 7]);
        let s = checked_piece(253, &src);
        assert_eq!(s.uniform, 1 + 3 + 2 + 2 * 4 + 7 * 256 + 7);
        assert_eq!(s.lanes, 1 + 3 + 4 * 5 + 14 * 129 + 7);
        let mut changed = src;
        changed[3 + 255] ^= 1; // last byte differs: cannot synthesize any of this block
        assert_eq!(checked_piece(253, &changed).uniform, s.uniform + 252);
    }

    #[test]
    fn every_delta_width_including_full_u32_range_round_trips() {
        let mut src = Vec::new();
        for width in 0..=32 {
            let spread = u32::MAX.checked_shr(32 - width).unwrap_or(0);
            let base = u32::MAX - spread;
            for lane in 0..32u64 {
                let delta = (lane * u64::from(spread) / 31) as u32;
                src.extend_from_slice(&(base + delta).to_le_bytes());
            }
        }
        let s = checked_piece(0, &src);
        assert_eq!(
            s.lanes,
            1 + (0u128..=30).map(|width| 5 + 4 * width).sum::<u128>() + 2 * 129
        );
        assert_eq!(s.uniform, s.raw + 1); // no full repeated block; explicit raw selector
    }

    #[test]
    fn tiny_adjacent_fragments_are_not_coalesced_or_rounded_outward() {
        let src = [82; 256];
        let mut total = Shape::default();
        for (a, b) in [(0, 0), (0, 127), (127, 254), (254, 256)] {
            let s = checked_piece(a, &src[a..b]);
            assert_eq!((s.uniform, s.lanes), (s.raw, s.raw));
            total.record(a, &src[a..b]);
        }
        assert_eq!((total.raw, total.uniform, total.lanes), (256, 256, 256));
        assert!(
            total
                .summary()
                .contains("uniform256_feasible_saved_fraction=0.000000")
        );
        let s = checked_piece(usize::MAX - 1, &[31; 259]); // phase only; end would overflow
        assert_eq!((s.uniform, s.lanes), (1 + 2 + 1 + 4 + 1, 1 + 2 + 2 * 5 + 1));
    }

    #[test]
    fn raw_tags_can_expand_and_overflow_freezes_all_counters_together() {
        let noisy = [0u32, u32::MAX].map(u32::to_le_bytes).concat().repeat(32);
        let mut s = checked_piece(0, &noisy);
        assert_eq!((s.uniform, s.lanes), (257, 257));
        assert!(
            s.summary()
                .contains("lanes32_feasible_saved_fraction=0.000000")
        );
        s.record(0, &[0; 256]); // retain the extra byte on the earlier incompressible piece
        assert_eq!((s.raw, s.uniform, s.lanes), (512, 263, 268));
        assert!(
            s.summary()
                .contains("uniform256_feasible_saved_fraction=0.486328")
        );
        let before = u128::MAX - 256;
        let mut total = Shape {
            raw: before,
            uniform: before,
            lanes: before,
            overflow: false,
        };
        total.record(0, &noisy); // raw would still fit, but neither framed total fits
        total.record(0, &[0]);
        assert!(total.summary().contains("COUNTER_OVERFLOW prefix only"));
        assert_eq!(
            (total.raw, total.uniform, total.lanes),
            (before, before, before)
        );
    }
}
