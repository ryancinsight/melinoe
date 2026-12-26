use alloc::collections::VecDeque;
use core::iter::FromIterator;

use crate::MelinoeCell;

/// A branded double-ended queue backed by `VecDeque<MelinoeCell<'brand, T>>`.
///
/// The queue owns allocation and indexing; Melinoe owns the access proof.
/// Element and slice borrows require a brand-matching permit and compile
/// to ordinary references over the underlying ring-buffer slices.
#[derive(Debug, Default)]
pub struct BrandedVecDeque<'brand, T> {
    pub(crate) cells: VecDeque<MelinoeCell<'brand, T>>,
}

impl<'brand, T> BrandedVecDeque<'brand, T> {
    /// Create an empty branded double-ended queue.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self {
            cells: VecDeque::new(),
        }
    }

    /// Create an empty branded double-ended queue with space for at least `capacity` values.
    #[inline]
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            cells: VecDeque::with_capacity(capacity),
        }
    }

    /// Generate `len` values in index order inside this brand.
    ///
    /// Mirrors [`BrandedVec::from_fn`](crate::collections::BrandedVec::from_fn):
    /// allocates once via a `TrustedLen` range iterator before transferring the
    /// backing buffer into [`VecDeque`].
    #[inline]
    #[must_use]
    pub fn from_fn<F>(len: usize, generate: F) -> Self
    where
        F: FnMut(usize) -> T,
    {
        Self {
            cells: VecDeque::from(crate::collections::BrandedVec::from_fn(len, generate).cells),
        }
    }

    /// Create a branded double-ended queue containing `len` clones of `value`.
    ///
    /// Allocates through `vec![value; len]` before wrapping in place so
    /// zero-valued elements can take the allocator's zeroed-page fast path.
    #[inline]
    #[must_use]
    pub fn from_elem(value: T, len: usize) -> Self
    where
        T: Clone,
    {
        Self::from(alloc::vec![value; len])
    }

    /// Return the number of values in the queue.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// Return `true` when the queue contains no values.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Return the current allocation capacity.
    #[inline]
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.cells.capacity()
    }

    /// Return the Melinoe cell storage.
    #[inline]
    #[must_use]
    pub fn as_cells(&self) -> &VecDeque<MelinoeCell<'brand, T>> {
        &self.cells
    }

    /// Return the Melinoe cell storage with unique ownership.
    #[inline]
    #[must_use]
    pub fn as_mut_cells(&mut self) -> &mut VecDeque<MelinoeCell<'brand, T>> {
        &mut self.cells
    }
}

impl<'brand, T> FromIterator<T> for BrandedVecDeque<'brand, T> {
    #[inline]
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self {
            cells: iter.into_iter().map(MelinoeCell::new).collect(),
        }
    }
}

impl<'brand, T> Extend<T> for BrandedVecDeque<'brand, T> {
    #[inline]
    fn extend<I>(&mut self, iter: I)
    where
        I: IntoIterator<Item = T>,
    {
        self.cells.extend(iter.into_iter().map(MelinoeCell::new));
    }
}

impl<'brand, T> From<alloc::vec::Vec<T>> for BrandedVecDeque<'brand, T> {
    #[inline]
    fn from(values: alloc::vec::Vec<T>) -> Self {
        Self {
            cells: VecDeque::from(crate::collections::BrandedVec::from(values).cells),
        }
    }
}

impl<'brand, T> From<VecDeque<T>> for BrandedVecDeque<'brand, T> {
    /// Converts a `VecDeque<T>` without allocating.
    ///
    /// Runs in `O(1)` when contiguous at `head == 0`, and performs an `O(n)`
    /// in-place linearization when `head > 0` or wrapped.
    #[inline]
    fn from(values: VecDeque<T>) -> Self {
        let values = alloc::vec::Vec::from(values);
        // SAFETY: `MelinoeCell<'brand, T>` is `#[repr(transparent)]` over
        // `UnsafeCell<T>`, so element size, alignment, and validity match `T`.
        // `ManuallyDrop` transfers the `Vec` allocation once through
        // `Vec::from_raw_parts` without assuming `VecDeque` layout equality.
        let cells = unsafe {
            let mut values = core::mem::ManuallyDrop::new(values);
            let len = values.len();
            let cap = values.capacity();
            let ptr = values.as_mut_ptr().cast::<MelinoeCell<'brand, T>>();
            alloc::vec::Vec::from_raw_parts(ptr, len, cap)
        };
        Self {
            cells: VecDeque::from(cells),
        }
    }
}

impl<'brand, T> IntoIterator for BrandedVecDeque<'brand, T> {
    type Item = T;
    type IntoIter = alloc::collections::vec_deque::IntoIter<T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.into_vec_deque().into_iter()
    }
}
