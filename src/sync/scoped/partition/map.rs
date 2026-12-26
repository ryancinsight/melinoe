//! Mutable-shard partition drivers: split a branded region into disjoint
//! [`WriterShard`]s and run a closure on each concurrently.
//!
//! Each driver reduces to one call into [`driver_core::drive`]; the per-index
//! shard construction is expressed through [`WriterShard::par_chunks`], the
//! crate's single authoritative home for the disjoint sub-slice range math (so
//! this module never hand-rolls `from_raw_parts_mut`).

use std::vec::Vec;

use crate::cell::MelinoeCell;
use crate::region::WriterShard;

use super::driver_core::{drive, drive_for_each, drive_for_each_on, drive_on};
use super::executor::ParallelExecutor;
use super::plan::{AvailableParallelism, PartitionPlan, PartitionPolicy};

/// Split `cells` into `parts` disjoint shards and run `f` on each concurrently,
/// returning the per-shard results in partition order.
///
/// Each invocation of `f` receives the global start index of its partition (the
/// offset of the shard's first cell within `cells`) and the [`WriterShard`]
/// itself. Because the shards are non-overlapping, the writes proceed in
/// parallel with no atomics and no locks; the only synchronization is the
/// thread join at the end of the scope.
///
/// `parts` is clamped to at least `1`. The number of shards is
/// `min(parts, cells.len())` (no empty shards are produced).
///
/// # Panics
///
/// Propagates (re-raises) any panic that unwinds out of `f` on a worker thread.
///
/// # Examples
///
/// ```
/// use melinoe::sync::partition_map;
/// use melinoe::{brand_scope, MelinoeCell};
///
/// brand_scope(|token| {
///     let mut cells: Vec<MelinoeCell<'_, usize>> =
///         (0..8).map(|_| MelinoeCell::new(0)).collect();
///
///     // Four threads each fill their disjoint partition with global indices.
///     let written: Vec<usize> = partition_map(&mut cells, 4, |start, mut shard| {
///         for (j, slot) in shard.iter_mut().enumerate() {
///             *slot = start + j;
///         }
///         shard.len()
///     });
///     assert_eq!(written.iter().sum::<usize>(), 8);
///
///     // Read the whole region back via the token: every cell holds its index.
///     let snap = token.share();
///     for (k, c) in cells.iter().enumerate() {
///         assert_eq!(*c.borrow(snap), k);
///     }
/// });
/// ```
#[inline]
pub fn partition_map<'brand, T, R, F>(
    cells: &mut [MelinoeCell<'brand, T>],
    parts: usize,
    f: F,
) -> Vec<R>
where
    T: Send,
    R: Send,
    F: Fn(usize, WriterShard<'_, 'brand, T>) -> R + Sync,
{
    partition_map_with(cells, PartitionPlan::parts(parts), f)
}

/// Split `cells` according to `plan` and run `f` on each disjoint shard
/// concurrently, returning per-shard results in partition order.
///
/// Accepts either the runtime [`PartitionPlan`] enum or a zero-sized
/// compile-time [`PartitionPolicy`] (`FixedParts`, `FixedChunk`,
/// `AvailableParallelism`).
///
/// # Panics
///
/// Propagates (re-raises) any panic that unwinds out of `f` on a worker thread.
#[inline]
pub fn partition_map_with<'brand, T, R, F>(
    cells: &mut [MelinoeCell<'brand, T>],
    plan: impl PartitionPolicy,
    f: F,
) -> Vec<R>
where
    T: Send,
    R: Send,
    F: Fn(usize, WriterShard<'_, 'brand, T>) -> R + Sync,
{
    if cells.is_empty() {
        return Vec::new();
    }
    let chunk_size = plan.chunk_len_for(cells.len()).max(1);
    let par = WriterShard::new(cells).par_chunks(chunk_size);
    let num_chunks = par.len();

    drive(num_chunks, |index| {
        // SAFETY: `drive` invokes each `index` in `0..num_chunks` at most once
        // (both the registered-executor and scoped-thread paths uphold this), and
        // `num_chunks == par.len()`, so every `index` is in range and requested
        // exactly once — the disjointness and single-use contract of
        // `get_unchecked_chunk_with_start`. The shard's `'a` borrow is the
        // exclusive borrow of `cells` captured by `par`, kept alive across the
        // whole `drive` call.
        let (start, shard) = unsafe { par.get_unchecked_chunk_with_start(index) };
        f(start, shard)
    })
}

/// Split `cells` according to `plan` and run `f` on each disjoint shard
/// directly on the statically known [`ParallelExecutor`] `E`, returning
/// per-shard results in partition order.
///
/// Bypasses the global executor `AtomicPtr` load and indirect shim call.
///
/// # Panics
///
/// Propagates (re-raises) any panic that unwinds out of `f` on a worker thread.
#[inline]
pub fn partition_map_on<'brand, E, T, R, F>(
    cells: &mut [MelinoeCell<'brand, T>],
    plan: impl PartitionPolicy,
    f: F,
) -> Vec<R>
where
    E: ParallelExecutor,
    T: Send,
    R: Send,
    F: Fn(usize, WriterShard<'_, 'brand, T>) -> R + Sync,
{
    if cells.is_empty() {
        return Vec::new();
    }
    let chunk_size = plan.chunk_len_for(cells.len()).max(1);
    let par = WriterShard::new(cells).par_chunks(chunk_size);
    let num_chunks = par.len();

    drive_on::<E, _, _>(num_chunks, |index| {
        // SAFETY: `drive_on` invokes each `index` in `0..num_chunks` exactly
        // once via `E::run_indexed`'s contract, matching
        // `get_unchecked_chunk_with_start`.
        let (start, shard) = unsafe { par.get_unchecked_chunk_with_start(index) };
        f(start, shard)
    })
}

/// Split `cells` using the process's reported hardware parallelism and run `f`
/// on each disjoint shard concurrently.
///
/// Equivalent to `partition_map_with(cells, AvailableParallelism, f)`.
#[inline]
pub fn partition_map_available<'brand, T, R, F>(
    cells: &mut [MelinoeCell<'brand, T>],
    f: F,
) -> Vec<R>
where
    T: Send,
    R: Send,
    F: Fn(usize, WriterShard<'_, 'brand, T>) -> R + Sync,
{
    partition_map_with(cells, AvailableParallelism, f)
}

/// Split `cells` into `parts` disjoint shards and run `f` on each concurrently,
/// discarding results.
///
/// Convenience wrapper over [`partition_map`] for the common write-only case.
///
/// # Panics
///
/// Propagates any panic from a worker thread, as [`partition_map`].
#[inline]
pub fn partition_for_each<'brand, T, F>(cells: &mut [MelinoeCell<'brand, T>], parts: usize, f: F)
where
    T: Send,
    F: Fn(usize, WriterShard<'_, 'brand, T>) + Sync,
{
    partition_for_each_with(cells, PartitionPlan::parts(parts), f);
}

/// Split `cells` according to `plan` and run `f` on each disjoint shard
/// concurrently, discarding results.
///
/// # Panics
///
/// Propagates any panic from a worker thread, as [`partition_map_with`].
#[inline]
pub fn partition_for_each_with<'brand, T, F>(
    cells: &mut [MelinoeCell<'brand, T>],
    plan: impl PartitionPolicy,
    f: F,
) where
    T: Send,
    F: Fn(usize, WriterShard<'_, 'brand, T>) + Sync,
{
    if cells.is_empty() {
        return;
    }
    let chunk_size = plan.chunk_len_for(cells.len()).max(1);
    let par = WriterShard::new(cells).par_chunks(chunk_size);
    let num_chunks = par.len();

    drive_for_each(num_chunks, |index| {
        // SAFETY: `drive_for_each` invokes each `index` in `0..num_chunks` at
        // most once, and `num_chunks == par.len()`, matching
        // `get_unchecked_chunk_with_start`'s disjointness and single-use
        // contract.
        let (start, shard) = unsafe { par.get_unchecked_chunk_with_start(index) };
        f(start, shard);
    });
}

/// Split `cells` according to `plan` and run `f` on each disjoint shard
/// directly on the statically known [`ParallelExecutor`] `E`, discarding
/// results.
///
/// # Panics
///
/// Propagates any panic from a worker thread, as [`partition_map_on`].
#[inline]
pub fn partition_for_each_on<'brand, E, T, F>(
    cells: &mut [MelinoeCell<'brand, T>],
    plan: impl PartitionPolicy,
    f: F,
) where
    E: ParallelExecutor,
    T: Send,
    F: Fn(usize, WriterShard<'_, 'brand, T>) + Sync,
{
    if cells.is_empty() {
        return;
    }
    let chunk_size = plan.chunk_len_for(cells.len()).max(1);
    let par = WriterShard::new(cells).par_chunks(chunk_size);
    let num_chunks = par.len();

    drive_for_each_on::<E, _>(num_chunks, |index| {
        // SAFETY: `drive_for_each_on` invokes each `index` in `0..num_chunks`
        // exactly once via `E::run_indexed`'s contract, matching
        // `get_unchecked_chunk_with_start`.
        let (start, shard) = unsafe { par.get_unchecked_chunk_with_start(index) };
        f(start, shard);
    });
}

/// Split `cells` using the process's reported hardware parallelism and run `f`
/// on each disjoint shard concurrently, discarding results.
#[inline]
pub fn partition_for_each_available<'brand, T, F>(cells: &mut [MelinoeCell<'brand, T>], f: F)
where
    T: Send,
    F: Fn(usize, WriterShard<'_, 'brand, T>) + Sync,
{
    partition_for_each_with(cells, AvailableParallelism, f);
}
