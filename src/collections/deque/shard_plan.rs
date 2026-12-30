//! Indexed partitioning of the two physical slices in a deque.

use crate::region::partition_count;
use crate::sync::{
    drive, drive_for_each, drive_for_each_on, drive_on, ParallelExecutor, PartitionPolicy,
};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DequeSegment {
    Front,
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DequeShard {
    pub(super) start: usize,
    pub(super) segment: DequeSegment,
    pub(super) offset: usize,
    pub(super) len: usize,
}

#[derive(Clone, Copy)]
pub(super) struct DequeShardPlan {
    total_len: usize,
    front_len: usize,
    chunk_len: usize,
    front_count: usize,
    shard_count: usize,
    split: bool,
}

impl DequeShardPlan {
    pub(super) fn from_lengths(
        front_len: usize,
        back_len: usize,
        plan: impl PartitionPolicy,
    ) -> Self {
        let total_len = front_len + back_len;
        let chunk_len = plan.chunk_len_for(total_len).max(1);
        let split = back_len != 0 && front_len % chunk_len != 0;
        Self {
            total_len,
            front_len,
            chunk_len,
            front_count: partition_count(front_len, chunk_len),
            // A split implies chunk_len >= 2, leaving room for the extra shard
            // even if total_len is usize::MAX for zero-sized values.
            shard_count: partition_count(total_len, chunk_len) + usize::from(split),
            split,
        }
    }

    /// Intersect the indexed logical chunk with exactly one physical slice.
    ///
    /// Only the chunk containing the splice can intersect both slices. When it
    /// splits, its back half is the first back shard and repeats its logical
    /// index. All later physical shards therefore map to logical index i - 1.
    /// These nonempty intersections tile both slices in deque order.
    #[inline]
    fn shard(&self, index: usize) -> DequeShard {
        debug_assert!(index < self.shard_count);
        let is_back = index >= self.front_count;
        let logical = index - usize::from(is_back && self.split);
        let start = logical * self.chunk_len;
        let end = start + self.chunk_len.min(self.total_len - start);
        if is_back {
            let start = start.max(self.front_len);
            DequeShard {
                start,
                segment: DequeSegment::Back,
                offset: start - self.front_len,
                len: end - start,
            }
        } else {
            DequeShard {
                start,
                segment: DequeSegment::Front,
                offset: start,
                len: end.min(self.front_len) - start,
            }
        }
    }

    #[inline]
    pub(super) fn map<R, F>(&self, f: F) -> Vec<R>
    where
        R: Send,
        F: Fn(DequeShard) -> R + Sync,
    {
        if self.shard_count == 0 {
            return Vec::new();
        }
        drive(self.shard_count, |index| f(self.shard(index)))
    }

    #[inline]
    pub(super) fn map_on<E, R, F>(&self, f: F) -> Vec<R>
    where
        E: ParallelExecutor,
        R: Send,
        F: Fn(DequeShard) -> R + Sync,
    {
        if self.shard_count == 0 {
            return Vec::new();
        }
        drive_on::<E, _, _>(self.shard_count, |index| f(self.shard(index)))
    }

    #[inline]
    pub(super) fn for_each<F>(&self, f: F)
    where
        F: Fn(DequeShard) + Sync,
    {
        if self.shard_count == 0 {
            return;
        }
        drive_for_each(self.shard_count, |index| f(self.shard(index)));
    }

    #[inline]
    pub(super) fn for_each_on<E, F>(&self, f: F)
    where
        E: ParallelExecutor,
        F: Fn(DequeShard) + Sync,
    {
        if self.shard_count == 0 {
            return;
        }
        drive_for_each_on::<E, _>(self.shard_count, |index| f(self.shard(index)));
    }
}

impl DequeShard {
    #[inline]
    pub(super) fn read_slice<'a, T>(self, front: &'a [T], back: &'a [T]) -> &'a [T] {
        let values = match self.segment {
            DequeSegment::Front => front,
            DequeSegment::Back => back,
        };
        &values[self.offset..self.offset + self.len]
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::{DequeSegment, DequeShard, DequeShardPlan};
    use crate::sync::PartitionPlan;
    use alloc::vec::Vec;

    #[test]
    fn plan_covers_both_slices_in_logical_order_without_empty_shards() {
        for front_len in 0..=8 {
            for back_len in 0..=8 {
                for chunk in [1, 2, 3, 5, 8, usize::MAX] {
                    let total = front_len + back_len;
                    let mut expected = Vec::new();
                    for start in (0..total).step_by(chunk) {
                        let end = start + chunk.min(total - start);
                        // Intersect the logical chunk with the two physical slices.
                        for (segment, base, limit) in [
                            (DequeSegment::Front, 0, front_len),
                            (DequeSegment::Back, front_len, total),
                        ] {
                            let left = start.max(base);
                            let right = end.min(limit);
                            if left < right {
                                expected.push(DequeShard {
                                    start: left,
                                    segment,
                                    offset: left - base,
                                    len: right - left,
                                });
                            }
                        }
                    }
                    let plan = DequeShardPlan::from_lengths(
                        front_len,
                        back_len,
                        PartitionPlan::chunk_size(chunk),
                    );
                    let actual: Vec<_> = (0..plan.shard_count)
                        .map(|index| plan.shard(index))
                        .collect();
                    assert_eq!(actual, expected);
                }
            }
        }
    }

    #[test]
    fn a_split_near_the_maximum_length_retains_the_final_short_shard() {
        let total = usize::MAX;
        let plan = DequeShardPlan::from_lengths(total - 2, 2, PartitionPlan::chunk_size(2));
        let indices = plan.shard_count - 3..plan.shard_count;
        let tail: Vec<_> = indices
            .map(|index| {
                let shard = plan.shard(index);
                (shard.start, shard.segment, shard.offset, shard.len)
            })
            .collect();
        assert_eq!(
            tail,
            [
                (total - 3, DequeSegment::Front, total - 3, 1),
                (total - 2, DequeSegment::Back, 0, 1),
                (total - 1, DequeSegment::Back, 1, 1),
            ]
        );
    }
}
