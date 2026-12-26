use crate::cell::MelinoeCell;

use super::WriterShard;

/// Iterator over disjoint [`WriterShard`]s produced by [`WriterShard::chunks`].
///
/// Each yielded shard owns a non-overlapping sub-slice carved off the front of
/// the remaining region with [`slice::split_at_mut`], so all yielded shards are
/// mutually disjoint and may be written in parallel.
#[must_use = "iterators are lazy and do nothing unless consumed"]
pub struct ShardChunks<'a, 'brand, T> {
    pub(super) rest: &'a mut [MelinoeCell<'brand, T>],
    pub(super) chunk: usize,
}

impl<'a, 'brand, T> Iterator for ShardChunks<'a, 'brand, T> {
    type Item = WriterShard<'a, 'brand, T>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let slice = core::mem::take(&mut self.rest);
        let mid = self.chunk.min(slice.len());
        let (head, tail) = slice.split_at_mut(mid);
        self.rest = tail;
        Some(WriterShard::new(head))
    }

    /// Exact remaining shard count: `ceil(remaining / chunk)`, the single source
    /// of truth the partition driver reserves worker capacity from.
    ///
    /// `chunk` is `>= 1` (clamped in [`WriterShard::chunks`]), so it delegates
    /// to the crate's single overflow-safe ceiling, `partition_count(len,
    /// chunk)`, shared with [`ParChunks::len`](super::ParChunks::len).
    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let shards = super::partition_count(self.rest.len(), self.chunk);
        (shards, Some(shards))
    }

    #[inline]
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        let slice = core::mem::take(&mut self.rest);
        if slice.is_empty() {
            return None;
        }
        let skip = n.checked_mul(self.chunk)?;
        if skip >= slice.len() {
            return None;
        }
        let (_, remaining) = slice.split_at_mut(skip);
        let mid = self.chunk.min(remaining.len());
        let (head, tail) = remaining.split_at_mut(mid);
        self.rest = tail;
        Some(WriterShard::new(head))
    }

    #[inline]
    fn fold<B, F>(self, mut init: B, mut f: F) -> B
    where
        F: FnMut(B, Self::Item) -> B,
    {
        let mut slice = self.rest;
        while !slice.is_empty() {
            let mid = self.chunk.min(slice.len());
            let (head, tail) = slice.split_at_mut(mid);
            slice = tail;
            init = f(init, WriterShard::new(head));
        }
        init
    }
}

impl<'a, 'brand, T> DoubleEndedIterator for ShardChunks<'a, 'brand, T> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let slice = core::mem::take(&mut self.rest);
        let rem = slice.len() % self.chunk;
        let back_len = if rem == 0 { self.chunk } else { rem };
        let (head, tail) = slice.split_at_mut(slice.len() - back_len);
        self.rest = head;
        Some(WriterShard::new(tail))
    }

    #[inline]
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        let slice = core::mem::take(&mut self.rest);
        if slice.is_empty() {
            return None;
        }
        let rem = slice.len() % self.chunk;
        let last_len = if rem == 0 { self.chunk } else { rem };
        let (start, end) = if n == 0 {
            (slice.len() - last_len, slice.len())
        } else {
            let extra = (n - 1).checked_mul(self.chunk)?;
            let drop_tail = last_len.checked_add(extra)?;
            if drop_tail >= slice.len() {
                return None;
            }
            let end = slice.len() - drop_tail;
            // `end` is a positive multiple of `self.chunk` because both
            // `slice.len() - last_len` and `extra` are multiples of `self.chunk`.
            (end - self.chunk, end)
        };
        let (kept, _) = slice.split_at_mut(end);
        let (head, target) = kept.split_at_mut(start);
        self.rest = head;
        Some(WriterShard::new(target))
    }

    #[inline]
    fn rfold<B, F>(self, mut init: B, mut f: F) -> B
    where
        F: FnMut(B, Self::Item) -> B,
    {
        let mut slice = self.rest;
        while !slice.is_empty() {
            let rem = slice.len() % self.chunk;
            let back_len = if rem == 0 { self.chunk } else { rem };
            let (head, tail) = slice.split_at_mut(slice.len() - back_len);
            slice = head;
            init = f(init, WriterShard::new(tail));
        }
        init
    }
}

// `size_hint` returns an exact, consistent bound (the remaining shard count is
// fully determined by the unconsumed length and the fixed `chunk`), so the
// iterator is exact-size; the default `len` derives from `size_hint`.
impl<'a, 'brand, T> ExactSizeIterator for ShardChunks<'a, 'brand, T> {}

// Once `rest` is empty, both `next` and `next_back` keep returning `None`.
impl<'a, 'brand, T> core::iter::FusedIterator for ShardChunks<'a, 'brand, T> {}

impl<'a, 'brand, T> core::fmt::Debug for ShardChunks<'a, 'brand, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ShardChunks")
            .field("remaining", &self.rest.len())
            .field("chunk", &self.chunk)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_chunks_nth_and_nth_back_handle_zst_scale_without_overflow() {
        let chunk = usize::MAX / 2 + 2;
        let ptr = core::ptr::NonNull::<MelinoeCell<'_, ()>>::dangling().as_ptr();
        // SAFETY: `()` is zero-sized and `ptr` is non-null and aligned; the slice
        // represents `usize::MAX` ZST slots with no allocation or dereference.
        let zst_slice = unsafe { core::slice::from_raw_parts_mut(ptr, usize::MAX) };
        let mut fwd = WriterShard::new(zst_slice).chunks(chunk);
        assert_eq!(fwd.len(), 2);
        assert_eq!(fwd.nth(1).map(|s| s.len()), Some(usize::MAX - chunk));
        assert_eq!(fwd.len(), 0);
        assert!(fwd.next().is_none());

        // SAFETY: as above; `zst_slice` was dropped with `fwd`.
        let zst_slice = unsafe { core::slice::from_raw_parts_mut(ptr, usize::MAX) };
        let mut bwd = WriterShard::new(zst_slice).chunks(chunk);
        assert_eq!(bwd.nth_back(1).map(|s| s.len()), Some(chunk));
        assert_eq!(bwd.len(), 0);
        assert!(bwd.next_back().is_none());

        // SAFETY: as above.
        let zst_slice = unsafe { core::slice::from_raw_parts_mut(ptr, usize::MAX) };
        let mut oob = WriterShard::new(zst_slice).chunks(chunk);
        assert!(oob.nth_back(2).is_none());
        assert_eq!(oob.len(), 0);

        // `chunk = 1` at `usize::MAX` scale exercises `nth` / `nth_back` boundaries.
        // SAFETY: as above.
        let zst_slice = unsafe { core::slice::from_raw_parts_mut(ptr, usize::MAX) };
        let mut ones_fwd = WriterShard::new(zst_slice).chunks(1);
        assert_eq!(ones_fwd.nth(usize::MAX - 1).map(|s| s.len()), Some(1));
        assert_eq!(ones_fwd.len(), 0);
        assert!(ones_fwd.next().is_none());

        // SAFETY: as above.
        let zst_slice = unsafe { core::slice::from_raw_parts_mut(ptr, usize::MAX) };
        let mut ones_rev = WriterShard::new(zst_slice).chunks(1);
        assert_eq!(ones_rev.nth_back(usize::MAX - 1).map(|s| s.len()), Some(1));
        assert_eq!(ones_rev.len(), 0);

        // SAFETY: as above.
        let zst_slice = unsafe { core::slice::from_raw_parts_mut(ptr, usize::MAX) };
        let mut ones_oob = WriterShard::new(zst_slice).chunks(1);
        assert!(ones_oob.nth_back(usize::MAX).is_none());
        assert_eq!(ones_oob.len(), 0);

        // `chunk = usize::MAX` yields a single full-length shard.
        // SAFETY: as above.
        let zst_slice = unsafe { core::slice::from_raw_parts_mut(ptr, usize::MAX) };
        let mut full = WriterShard::new(zst_slice).chunks(usize::MAX);
        assert_eq!(full.nth_back(0).map(|s| s.len()), Some(usize::MAX));
        assert_eq!(full.len(), 0);

        // SAFETY: as above.
        let zst_slice = unsafe { core::slice::from_raw_parts_mut(ptr, usize::MAX) };
        let mut full_oob = WriterShard::new(zst_slice).chunks(usize::MAX);
        assert!(full_oob.nth_back(1).is_none());
        assert_eq!(full_oob.len(), 0);
    }
}
