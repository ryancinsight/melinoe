use alloc::collections::VecDeque;

use crate::MelinoeCell;

use super::BrandedVecDeque;

impl<'brand, T> BrandedVecDeque<'brand, T> {
    /// Append `value` to the back of the queue.
    #[inline]
    pub fn push_back(&mut self, value: T) {
        self.cells.push_back(MelinoeCell::new(value));
    }

    /// Prepend `value` to the front of the queue.
    #[inline]
    pub fn push_front(&mut self, value: T) {
        self.cells.push_front(MelinoeCell::new(value));
    }

    /// Remove the last value and return it, if present.
    #[inline]
    pub fn pop_back(&mut self) -> Option<T> {
        self.cells.pop_back().map(MelinoeCell::into_inner)
    }

    /// Remove the first value and return it, if present.
    #[inline]
    pub fn pop_front(&mut self) -> Option<T> {
        self.cells.pop_front().map(MelinoeCell::into_inner)
    }

    /// Remove all values from the queue.
    #[inline]
    pub fn clear(&mut self) {
        self.cells.clear();
    }

    /// Reserve capacity for at least `additional` more values.
    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        self.cells.reserve(additional);
    }

    /// Reserve the minimum capacity for at least `additional` more values.
    #[inline]
    pub fn reserve_exact(&mut self, additional: usize) {
        self.cells.reserve_exact(additional);
    }

    /// Shrink capacity down to at least `min_capacity`.
    #[inline]
    pub fn shrink_to(&mut self, min_capacity: usize) {
        self.cells.shrink_to(min_capacity);
    }

    /// Shrink capacity as close to length as the allocator permits.
    #[inline]
    pub fn shrink_to_fit(&mut self) {
        self.cells.shrink_to_fit();
    }

    /// Rearrange the internal ring buffer so all elements are contiguous in
    /// memory, returning a mutable slice over the whole queue.
    ///
    /// Calling this once before repeated reads or partitions lets
    /// [`borrow_cow`](Self::borrow_cow) and the partition drivers stay on their
    /// zero-allocation contiguous fast paths.
    #[inline]
    pub fn make_contiguous(&mut self) -> &mut [T] {
        crate::region::WriterShard::new(self.cells.make_contiguous()).into_mut_slice()
    }

    /// Shorten the queue to `len`, dropping trailing values.
    #[inline]
    pub fn truncate(&mut self, len: usize) {
        self.cells.truncate(len);
    }

    /// Swap the values at indices `a` and `b`.
    ///
    /// # Panics
    ///
    /// Panics if either index is out of bounds.
    #[inline]
    pub fn swap(&mut self, a: usize, b: usize) {
        self.cells.swap(a, b);
    }

    /// Create a draining iterator that removes the specified range, yielding the removed values.
    #[inline]
    pub fn drain<R>(&mut self, range: R) -> super::iter::BrandedVecDequeDrain<'_, 'brand, T>
    where
        R: core::ops::RangeBounds<usize>,
    {
        super::iter::BrandedVecDequeDrain {
            inner: self.cells.drain(range),
        }
    }

    /// Split the queue into two at the given index, returning the right part.
    #[inline]
    #[must_use]
    pub fn split_off(&mut self, at: usize) -> Self {
        Self {
            cells: self.cells.split_off(at),
        }
    }

    /// Move all elements from `other` into `self`, leaving `other` empty.
    #[inline]
    pub fn append(&mut self, other: &mut Self) {
        self.cells.append(&mut other.cells);
    }

    /// Retain only values for which `f` returns `true`.
    #[inline]
    pub fn retain_mut<F>(&mut self, mut f: F)
    where
        F: FnMut(&mut T) -> bool,
    {
        self.cells.retain_mut(|cell| f(cell.get_mut()));
    }

    /// Consume the branded queue and return the owned values as a `Vec<T>`.
    #[inline]
    #[must_use]
    pub fn into_vec(self) -> alloc::vec::Vec<T> {
        crate::collections::BrandedVec {
            cells: alloc::vec::Vec::from(self.cells),
        }
        .into_vec()
    }

    /// Consume the branded queue and return the owned values.
    ///
    /// Does not allocate: runs in `O(1)` when contiguous at `head == 0`, and
    /// performs an `O(n)` in-place linearization when `head > 0` or wrapped.
    #[inline]
    #[must_use]
    pub fn into_vec_deque(self) -> VecDeque<T> {
        let cells = alloc::vec::Vec::from(self.cells);
        // SAFETY: `MelinoeCell<'brand, T>` is `#[repr(transparent)]` over
        // `UnsafeCell<T>`, so element size, alignment, and validity match `T`.
        // `ManuallyDrop` transfers the `Vec` allocation once through
        // `Vec::from_raw_parts` without assuming `VecDeque` layout equality.
        let values = unsafe {
            let mut cells = core::mem::ManuallyDrop::new(cells);
            let len = cells.len();
            let cap = cells.capacity();
            let ptr = cells.as_mut_ptr().cast::<T>();
            alloc::vec::Vec::from_raw_parts(ptr, len, cap)
        };
        VecDeque::from(values)
    }
}
