//! One submission's logical byte stream, backed by independently owned blocks.

pub(super) const BLOCK: u64 = 8 << 20;

pub(super) struct Blocks<B> {
    blocks: Vec<B>,
    bytes: u64,
}

impl<B> Blocks<B> {
    /// `take` supplies one exclusive `BLOCK`-byte block per successful call.
    pub(super) fn try_new(
        bytes: u64,
        mut take: impl FnMut() -> Option<B>,
        mut rollback: impl FnMut(B),
    ) -> Option<Self> {
        // Reject a rounded backing size that cannot be represented, even if
        // the logical payload itself fits. Reserve before taking any blocks.
        let count = usize::try_from(bytes.checked_next_multiple_of(BLOCK)? / BLOCK).ok()?;
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(count).ok()?;
        for _ in 0..count {
            let Some(block) = take() else {
                for block in blocks {
                    rollback(block);
                }
                return None;
            };
            blocks.push(block);
        }
        Some(Self { blocks, bytes })
    }

    /// Return all blocks for reuse once this submission retires.
    pub(super) fn into_blocks(self) -> Vec<B> {
        self.blocks
    }

    /// Block, offset within it, and contiguous payload bytes starting there.
    pub(super) fn at(&self, logical: u64) -> Option<(&B, u64, u64)> {
        if logical >= self.bytes {
            return None;
        }
        let block = self.blocks.get(usize::try_from(logical / BLOCK).ok()?)?;
        let offset = logical % BLOCK;
        Some((block, offset, (BLOCK - offset).min(self.bytes - logical)))
    }

    pub(super) fn bytes(&self) -> u64 {
        self.bytes
    }
}

/// The single allocation is attempted only after all partially acquired
/// blocks have been released. Neither strategy publishes a partial packet.
pub(super) fn with_contiguous_fallback<B, T>(
    bytes: u64,
    take_block: impl FnMut() -> Option<B>,
    take_single: impl FnOnce() -> Option<B>,
    segmented: impl FnOnce(Blocks<B>) -> T,
    contiguous: impl FnOnce(B) -> T,
) -> Option<T> {
    match Blocks::try_new(bytes, take_block, drop) {
        Some(blocks) => Some(segmented(blocks)),
        None => take_single().map(contiguous),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn block_edges_and_partial_tail_exclude_padding() {
        for (tail, count) in [(0, 2), (3, 3)] {
            let bytes = 2 * BLOCK + tail;
            let mut ids = 0..count;
            let stream = Blocks::try_new(bytes, || ids.next(), |_| panic!("rollback")).unwrap();
            assert_eq!(stream.bytes(), bytes);
            assert_eq!(stream.at(0), Some((&0, 0, BLOCK)));
            assert_eq!(stream.at(BLOCK - 1), Some((&0, BLOCK - 1, 1)));
            assert_eq!(stream.at(BLOCK), Some((&1, 0, BLOCK)));
            assert_eq!(stream.at(2 * BLOCK - 1), Some((&1, BLOCK - 1, 1)));
            if tail != 0 {
                assert_eq!(stream.at(2 * BLOCK), Some((&2, 0, tail)));
                assert_eq!(stream.at(bytes - 1), Some((&2, tail - 1, 1)));
            }
            assert_eq!(stream.at(bytes), None);
            assert_eq!(stream.at(u64::MAX), None);
            assert_eq!(stream.into_blocks(), (0..count).collect::<Vec<_>>());
        }
    }

    #[test]
    fn empty_and_unrepresentable_backing_never_touch_the_pool() {
        let make = |bytes| Blocks::<u8>::try_new(bytes, || panic!("take"), |_| panic!("rollback"));
        let empty = make(0).unwrap();
        assert_eq!(empty.bytes(), 0);
        assert_eq!(empty.at(0), None);
        assert!(empty.into_blocks().is_empty());

        let last_full = u64::MAX - u64::MAX % BLOCK;
        assert!(make(last_full + 1).is_none());
        assert!(make(u64::MAX).is_none());
    }

    #[test]
    fn failure_at_each_block_returns_exactly_the_acquired_blocks() {
        for kth in 1..=4 {
            let mut attempts = 0;
            let mut returned = Vec::new();
            let stream = Blocks::try_new(
                3 * BLOCK + 1,
                || {
                    attempts += 1;
                    (attempts != kth).then_some(attempts)
                },
                |id| returned.push(id),
            );
            assert!(stream.is_none());
            assert_eq!(attempts, kth);
            returned.sort_unstable();
            assert_eq!(returned, (1..kth).collect::<Vec<_>>());
        }
    }

    #[test]
    fn contiguous_fallback_releases_every_partial_block_first() {
        use std::cell::Cell;
        struct Claim<'a>(&'a Cell<usize>);
        impl Drop for Claim<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }
        let live = Cell::new(0);
        for success in [true, false] {
            let result = with_contiguous_fallback(
                3 * BLOCK + 1,
                || {
                    if live.get() == 2 {
                        return None;
                    }
                    live.set(live.get() + 1);
                    Some(Claim(&live))
                },
                || {
                    assert_eq!(live.get(), 0);
                    success.then(|| {
                        live.set(1);
                        Claim(&live)
                    })
                },
                |_| panic!("partial packet published"),
                |one| one,
            );
            assert_eq!(result.is_some(), success);
            assert_eq!(live.get(), usize::from(success));
            drop(result);
            assert_eq!(live.get(), 0);
        }
    }

    #[test]
    fn retiring_one_generation_only_recycles_its_blocks() {
        let pool = RefCell::new(vec![4, 3, 2, 1]);
        let acquire = || {
            Blocks::try_new(
                BLOCK + 1,
                || pool.borrow_mut().pop(),
                |id| pool.borrow_mut().push(id),
            )
        };
        let first = acquire().unwrap();
        let second = acquire().unwrap();
        assert!(acquire().is_none());
        assert_eq!(first.at(BLOCK), Some((&2, 0, 1)));
        assert_eq!(second.at(BLOCK), Some((&4, 0, 1)));

        pool.borrow_mut().extend(first.into_blocks());
        let third = acquire().unwrap();
        assert_eq!(third.into_blocks(), vec![2, 1]);
        assert_eq!(second.into_blocks(), vec![3, 4]);
    }
}
