//! Shared-slice partition drivers: split a plain `&[T]` into disjoint shared
//! sub-slices and run a closure on each concurrently.
//!
//! The read-only counterpart to [`super::map`]. It shares the same engine
//! ([`driver_core::drive`]); the only difference is the per-index task builds a
//! shared `&[T]` sub-slice instead of a mutable [`WriterShard`].

use std::vec::Vec;

use super::driver_core::{drive, drive_for_each, drive_for_each_on, drive_on};
use super::executor::ParallelExecutor;
use super::plan::{AvailableParallelism, PartitionPlan, PartitionPolicy};
use crate::region::{partition_count, partition_range};

/// Split `slice` into `parts` disjoint shared shards and run `f` on each concurrently,
/// returning the per-shard results in partition order.
#[inline]
pub fn partition_read_map<T, R, F>(slice: &[T], parts: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &[T]) -> R + Sync,
{
    partition_read_map_with(slice, PartitionPlan::parts(parts), f)
}

/// Split `slice` according to `plan` and run `f` on each disjoint shared shard
/// concurrently, returning per-shard results in partition order.
///
/// Accepts either the runtime [`PartitionPlan`] enum or a zero-sized
/// compile-time [`PartitionPolicy`] (`FixedParts`, `FixedChunk`,
/// `AvailableParallelism`). If a custom parallel executor is registered, it
/// will be used instead of spawning raw OS threads.
#[inline]
pub fn partition_read_map_with<T, R, F>(slice: &[T], plan: impl PartitionPolicy, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &[T]) -> R + Sync,
{
    if slice.is_empty() {
        return Vec::new();
    }
    let chunk_size = plan.chunk_len_for(slice.len()).max(1);
    let slice_len = slice.len();
    let num_chunks = partition_count(slice_len, chunk_size);

    drive(num_chunks, |index| {
        let (start, end) = partition_range(slice_len, chunk_size, index);
        let len = end - start;
        // `drive` runs each `index` in `0..num_chunks` at most once, and
        // `num_chunks = 1 + (slice_len - 1) / chunk_size`, so
        // `start < slice_len` (without overflow) and `1 <= len <= slice_len -
        // start`. The ranges tile `0..slice_len` disjointly with ordinary safe
        // slicing.
        f(start, &slice[start..start + len])
    })
}

/// Split `slice` according to `plan` and run `f` directly on the statically
/// known [`ParallelExecutor`] `E`, returning per-shard results in partition
/// order.
#[inline]
pub fn partition_read_map_on<E, T, R, F>(slice: &[T], plan: impl PartitionPolicy, f: F) -> Vec<R>
where
    E: ParallelExecutor,
    T: Sync,
    R: Send,
    F: Fn(usize, &[T]) -> R + Sync,
{
    if slice.is_empty() {
        return Vec::new();
    }
    let chunk_size = plan.chunk_len_for(slice.len()).max(1);
    let slice_len = slice.len();
    let num_chunks = partition_count(slice_len, chunk_size);

    drive_on::<E, _, _>(num_chunks, |index| {
        let start = index * chunk_size;
        let len = chunk_size.min(slice_len - start);
        f(start, &slice[start..start + len])
    })
}

/// Split `slice` using the process's reported hardware parallelism and run `f`
/// on each disjoint shared shard concurrently, returning the per-shard results.
#[inline]
pub fn partition_read_map_available<T, R, F>(slice: &[T], f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &[T]) -> R + Sync,
{
    partition_read_map_with(slice, AvailableParallelism, f)
}

/// Split `slice` into `parts` disjoint shared shards and run `f` on each concurrently,
/// discarding results.
#[inline]
pub fn partition_read_for_each<T, F>(slice: &[T], parts: usize, f: F)
where
    T: Sync,
    F: Fn(usize, &[T]) + Sync,
{
    partition_read_for_each_with(slice, PartitionPlan::parts(parts), f);
}

/// Split `slice` according to `plan` and run `f` on each disjoint shared shard
/// concurrently, discarding results.
#[inline]
pub fn partition_read_for_each_with<T, F>(slice: &[T], plan: impl PartitionPolicy, f: F)
where
    T: Sync,
    F: Fn(usize, &[T]) + Sync,
{
    if slice.is_empty() {
        return;
    }
    let chunk_size = plan.chunk_len_for(slice.len()).max(1);
    let slice_len = slice.len();
    let num_chunks = partition_count(slice_len, chunk_size);

    drive_for_each(num_chunks, |index| {
        let start = index * chunk_size;
        let len = chunk_size.min(slice_len - start);
        f(start, &slice[start..start + len]);
    });
}

/// Split `slice` according to `plan` and run `f` directly on the statically
/// known [`ParallelExecutor`] `E`, discarding results.
#[inline]
pub fn partition_read_for_each_on<E, T, F>(slice: &[T], plan: impl PartitionPolicy, f: F)
where
    E: ParallelExecutor,
    T: Sync,
    F: Fn(usize, &[T]) + Sync,
{
    if slice.is_empty() {
        return;
    }
    let chunk_size = plan.chunk_len_for(slice.len()).max(1);
    let slice_len = slice.len();
    let num_chunks = partition_count(slice_len, chunk_size);

    drive_for_each_on::<E, _>(num_chunks, |index| {
        let start = index * chunk_size;
        let len = chunk_size.min(slice_len - start);
        f(start, &slice[start..start + len]);
    });
}

/// Split `slice` using the process's reported hardware parallelism and run `f`
/// on each disjoint shared shard concurrently, discarding results.
#[inline]
pub fn partition_read_for_each_available<T, F>(slice: &[T], f: F)
where
    T: Sync,
    F: Fn(usize, &[T]) + Sync,
{
    partition_read_for_each_with(slice, AvailableParallelism, f);
}
