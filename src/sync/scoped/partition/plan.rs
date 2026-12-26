use core::num::NonZeroUsize;
use core::sync::atomic::{AtomicUsize, Ordering};

static CACHED_PARALLELISM: AtomicUsize = AtomicUsize::new(0);

#[cold]
#[inline(never)]
fn init_available_parallelism() -> usize {
    let parts = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    CACHED_PARALLELISM.store(parts, Ordering::Relaxed);
    parts
}

#[inline]
pub(super) fn cached_available_parallelism() -> usize {
    let cached = CACHED_PARALLELISM.load(Ordering::Relaxed);
    if cached != 0 {
        cached
    } else {
        init_available_parallelism()
    }
}

mod sealed {
    pub trait Sealed {}
}

/// Sealed strategy trait resolving a shard-sizing policy to a per-shard chunk
/// length.
///
/// Accepting `impl PartitionPolicy` lets callers choose either the runtime
/// [`PartitionPlan`] enum or the zero-sized compile-time policies
/// ([`FixedParts`], [`FixedChunk`], [`AvailableParallelism`]) so the tiling
/// branch folds away at monomorphization time.
pub trait PartitionPolicy: sealed::Sealed + Copy {
    /// Resolve this policy to a concrete per-shard chunk size for a region of
    /// length `len` (always `>= 1`).
    #[must_use]
    fn chunk_len_for(self, len: usize) -> usize;
}

/// Compile-time fixed part-count policy (clamping `0` to `1`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedParts<const N: usize>;

/// Compile-time fixed chunk-size policy (clamping `0` to `1`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedChunk<const N: usize>;

/// Compile-time hardware-parallelism policy backed by a process-wide cached
/// `available_parallelism()` lookup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AvailableParallelism;

impl<const N: usize> sealed::Sealed for FixedParts<N> {}
impl<const N: usize> sealed::Sealed for FixedChunk<N> {}
impl sealed::Sealed for AvailableParallelism {}
impl sealed::Sealed for PartitionPlan {}

impl<const N: usize> PartitionPolicy for FixedParts<N> {
    #[inline]
    fn chunk_len_for(self, len: usize) -> usize {
        if N <= 1 {
            return len.max(1);
        }
        chunk_for_parts(len, N)
    }
}

impl<const N: usize> PartitionPolicy for FixedChunk<N> {
    #[inline]
    fn chunk_len_for(self, _len: usize) -> usize {
        if N == 0 {
            1
        } else {
            N
        }
    }
}

impl PartitionPolicy for AvailableParallelism {
    #[inline]
    fn chunk_len_for(self, len: usize) -> usize {
        chunk_for_parts(len, cached_available_parallelism())
    }
}

impl PartitionPolicy for PartitionPlan {
    #[inline]
    fn chunk_len_for(self, len: usize) -> usize {
        PartitionPlan::chunk_len_for(self, len)
    }
}

/// Shard sizing policy for partitioned scoped-thread execution.
///
/// The plan controls only how a region is tiled into non-empty
/// [`WriterShard`](crate::region::WriterShard)s. It does not introduce locks,
/// atomics, queues, or worker pools; each shard is still moved into one worker
/// and joined before the call returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartitionPlan {
    /// Split into at most this many non-empty shards.
    Parts(NonZeroUsize),
    /// Split into at most hardware-parallel shard count.
    ///
    /// This uses a cached `std::thread::available_parallelism()` lookup and
    /// falls back to one shard when the platform cannot report it. Consumers
    /// with a richer topology provider can pass its validated processor count
    /// to [`PartitionPlan::parts`] without adding a dependency to Melinoe.
    AvailableParallelism,
    /// Split into non-empty shards containing at most this many cells.
    ChunkSize(NonZeroUsize),
}

impl PartitionPlan {
    /// Create a fixed-part plan, clamping zero to one.
    #[inline]
    #[must_use]
    pub const fn parts(parts: usize) -> Self {
        Self::Parts(nonzero_or_one(parts))
    }

    /// Create a plan based on the process's reported hardware parallelism.
    #[inline]
    #[must_use]
    pub const fn available_parallelism() -> Self {
        Self::AvailableParallelism
    }

    /// Create a fixed-chunk-size plan, clamping zero to one.
    #[inline]
    #[must_use]
    pub const fn chunk_size(chunk_size: usize) -> Self {
        Self::ChunkSize(nonzero_or_one(chunk_size))
    }

    /// Resolve the plan to a concrete per-shard chunk size for a region of
    /// length `len`.
    ///
    /// Empty regions resolve to `1`, so callers can pass the result directly to
    /// slice `chunks`/Melinoe shard chunking without risking a zero chunk size.
    #[inline]
    #[must_use]
    pub fn chunk_len_for(self, len: usize) -> usize {
        match self {
            Self::Parts(parts) => chunk_for_parts(len, parts.get()),
            Self::AvailableParallelism => chunk_for_parts(len, cached_available_parallelism()),
            Self::ChunkSize(chunk_size) => chunk_size.get(),
        }
    }
}

#[inline]
const fn nonzero_or_one(value: usize) -> NonZeroUsize {
    if let Some(nz) = NonZeroUsize::new(value) {
        nz
    } else {
        // SAFETY: 1 is non-zero
        unsafe { NonZeroUsize::new_unchecked(1) }
    }
}

#[inline]
fn chunk_for_parts(len: usize, parts: usize) -> usize {
    // ceil(len / parts), clamped to `>= 1` so callers never receive a zero chunk
    // size. `partition_count` is the crate's single overflow-safe ceiling, so
    // this agrees with `ParChunks::len`/`ShardChunks::size_hint` by construction.
    crate::region::partition_count(len, parts).max(1)
}
