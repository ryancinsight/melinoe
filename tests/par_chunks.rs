//! Value-semantic tests for the indexed disjoint-shard accessor
//! [`WriterShard::par_chunks`] / [`ParChunks`], the random-access counterpart to
//! the sequential [`ShardChunks`](melinoe::region::ShardChunks) iterator used by
//! work-stealing consumers (e.g. `moirai-parallel`).

use melinoe::region::{ParChunks, WriterShard};
use melinoe::{brand_scope, MelinoeCell};

/// `len()` reports the exact partition count `ceil(n / chunk)` for representative
/// (n, chunk) pairs, and `0` for an empty region.
#[test]
fn par_chunks_len_is_exact_ceiling() {
    brand_scope(|_token| {
        // (n, chunk, expected partitions)
        let cases: &[(usize, usize, usize)] = &[
            (0, 4, 0),
            (1, 4, 1),
            (4, 4, 1),
            (5, 4, 2),
            (10, 3, 4), // 3,3,3,1
            (10, 1, 10),
            (7, 10, 1),
        ];
        for &(n, chunk, expected) in cases {
            let mut cells: Vec<MelinoeCell<'_, u8>> = (0..n).map(|_| MelinoeCell::new(0)).collect();
            let par = WriterShard::new(&mut cells).par_chunks(chunk);
            assert_eq!(par.len(), expected, "n={n} chunk={chunk}");
            assert_eq!(par.is_empty(), expected == 0, "n={n} chunk={chunk}");
        }
    });
}

/// `chunk_size` is clamped to at least one, matching the sequential `chunks`.
#[test]
fn par_chunks_zero_chunk_is_clamped_to_one() {
    brand_scope(|_token| {
        let mut cells: Vec<MelinoeCell<'_, u8>> = (0..5).map(|_| MelinoeCell::new(0)).collect();
        let par = WriterShard::new(&mut cells).par_chunks(0);
        // Clamped to chunk size 1 → one partition per cell.
        assert_eq!(par.len(), 5);
    });
}

/// A zero-sized slice can have `usize::MAX` elements without allocating that
/// many bytes. The final valid chunk must be clamped before its end overflows.
#[test]
fn par_chunks_clamps_final_large_zero_sized_partition() {
    let mut values = vec![(); usize::MAX];
    let cells = MelinoeCell::from_mut_slice(&mut values);
    let chunk = usize::MAX / 2 + 1;
    let par = WriterShard::new(cells).par_chunks(chunk);

    assert_eq!(par.len(), 2);
    // SAFETY: 1 is a valid index, requested once; no other shard is live.
    let final_shard = unsafe { par.get_unchecked_chunk(1) };
    assert_eq!(final_shard.len(), usize::MAX - chunk);
}

/// Partition property: fetching every index in `0..len()` yields shards whose
/// lengths sum to `n` and whose global offsets tile `0..n` exactly once (no gap,
/// no overlap). Each index is requested exactly once, satisfying the accessor
/// contract.
#[test]
fn par_chunks_partitions_cover_region_exactly_once() {
    brand_scope(|token| {
        const N: usize = 23;
        const CHUNK: usize = 4;
        let mut cells: Vec<MelinoeCell<'_, usize>> = (0..N).map(|_| MelinoeCell::new(0)).collect();

        let par = WriterShard::new(&mut cells).par_chunks(CHUNK);
        let num = par.len();
        assert_eq!(num, N.div_ceil(CHUNK)); // 6 partitions: 4,4,4,4,4,3

        let mut total_len = 0usize;
        let mut expected_start = 0usize;
        for index in 0..num {
            // SAFETY: `index` ranges over `0..par.len()` exactly once, and each
            // returned shard is dropped before the next `get` (sequential loop),
            // so no two shards alias — the accessor contract holds.
            let mut shard = unsafe { par.get_unchecked_chunk(index) };
            // The shard sits at global offset `index * CHUNK`; write that offset
            // into every one of its cells so we can prove tiling from the region.
            let start = index * CHUNK;
            assert_eq!(
                start, expected_start,
                "partitions are gap-free and in order"
            );
            for (j, slot) in shard.iter_mut().enumerate() {
                *slot = start + j;
            }
            total_len += shard.len();
            expected_start += shard.len();
        }
        assert_eq!(total_len, N, "partitions cover every cell");

        // Every cell now holds its own global index → disjoint, complete tiling.
        let snap = token.share();
        for (k, c) in cells.iter().enumerate() {
            assert_eq!(*c.borrow(snap), k);
        }
    });
}

/// Disjoint mutation through two *different* indices held live simultaneously
/// does not alias: distinct values written via `get(i)` and `get(j)` both land.
#[test]
fn par_chunks_disjoint_indices_do_not_alias() {
    brand_scope(|token| {
        // Six cells, chunk 2 → three partitions [0,1] [2,3] [4,5].
        let mut cells: [MelinoeCell<'_, i64>; 6] = core::array::from_fn(|_| MelinoeCell::new(-1));
        let par = WriterShard::new(&mut cells).par_chunks(2);
        assert_eq!(par.len(), 3);

        // Hold partitions 0 and 2 live at the same time and write distinct
        // sentinels through each. If they aliased, one write would clobber the
        // other; the disjoint-range guarantee makes both independent. The inner
        // scope ends the shards' (and `par`'s) exclusive borrow of `cells` before
        // the token read below.
        {
            // SAFETY: indices 0 and 2 are distinct and each requested exactly
            // once, so their `[0,2)` and `[4,6)` ranges do not overlap.
            let mut a = unsafe { par.get_unchecked_chunk(0) };
            let mut b = unsafe { par.get_unchecked_chunk(2) };
            for slot in &mut a {
                *slot = 7;
            }
            for slot in &mut b {
                *slot = 9;
            }
        }

        let snap = token.share();
        let seen: [i64; 6] = core::array::from_fn(|k| *cells[k].borrow(snap));
        // Partition 1 ([2,3]) untouched (-1); 0 → 7, 2 → 9.
        assert_eq!(seen, [7, 7, -1, -1, 9, 9]);
    });
}

/// A single partition covering a whole small region reads and writes as the full
/// slice, and `get_unchecked_chunk` returns a shard whose `as_slice` matches.
#[test]
fn par_chunks_single_partition_is_whole_region() {
    brand_scope(|token| {
        let mut cells: [MelinoeCell<'_, u32>; 3] =
            core::array::from_fn(|i| MelinoeCell::new(i as u32));
        let par = WriterShard::new(&mut cells).par_chunks(8); // chunk > len → 1 partition
        assert_eq!(par.len(), 1);

        // The inner scope ends the shard's borrow of `cells` before the token
        // read below.
        {
            // SAFETY: index 0 is the only partition and is requested once.
            let mut shard = unsafe { par.get_unchecked_chunk(0) };
            assert_eq!(shard.as_slice(), &[0, 1, 2]);
            for slot in &mut shard {
                *slot += 100;
            }
        }

        let snap = token.share();
        let seen: [u32; 3] = core::array::from_fn(|k| *cells[k].borrow(snap));
        assert_eq!(seen, [100, 101, 102]);
    });
}

/// `ParChunks` is `Send + Sync` (when `T: Send`), so a driver can move the view
/// and hand shards across threads — the property a work-stealing pool relies on.
#[test]
fn par_chunks_is_send_sync() {
    fn assert_send_sync<X: Send + Sync>() {}
    assert_send_sync::<ParChunks<'static, 'static, u64>>();
}

#[test]
fn par_chunks_get_unchecked_chunk_with_start_matches_ragged_and_single_regions() {
    brand_scope(|_token| {
        // Ragged multi-partition region: 10 elements in chunks of 3 -> (0,3), (3,3), (6,3), (9,1).
        let mut cells: Vec<MelinoeCell<'_, usize>> = (0..10).map(MelinoeCell::new).collect();
        let par = WriterShard::new(&mut cells).par_chunks(3);
        assert_eq!(par.len(), 4);
        let expected: [(usize, &[usize]); 4] =
            [(0, &[0, 1, 2]), (3, &[3, 4, 5]), (6, &[6, 7, 8]), (9, &[9])];
        for (idx, (exp_start, exp_vals)) in expected.into_iter().enumerate() {
            // SAFETY: each index in `0..par.len()` is requested once and the
            // returned shard is dropped before the next iteration.
            let (start, shard) = unsafe { par.get_unchecked_chunk_with_start(idx) };
            assert_eq!(start, exp_start);
            assert_eq!(shard.as_slice(), exp_vals);
        }

        // Single-partition region: chunk >= len.
        let mut single: [MelinoeCell<'_, usize>; 3] = [
            MelinoeCell::new(10),
            MelinoeCell::new(20),
            MelinoeCell::new(30),
        ];
        let par_single = WriterShard::new(&mut single).par_chunks(8);
        assert_eq!(par_single.len(), 1);
        // SAFETY: index 0 is the sole partition and requested once.
        let (start, shard) = unsafe { par_single.get_unchecked_chunk_with_start(0) };
        assert_eq!(start, 0);
        assert_eq!(shard.as_slice(), &[10, 20, 30]);
    });
}

#[test]
fn shard_chunks_supports_double_ended_and_fused_iteration() {
    use core::iter::FusedIterator;

    fn assert_fused<I: FusedIterator>(_: &I) {}

    brand_scope(|_token| {
        let mut cells: Vec<MelinoeCell<'_, usize>> = (0..10).map(MelinoeCell::new).collect();
        let mut chunks = WriterShard::new(&mut cells).chunks(3);
        assert_fused(&chunks);
        assert_eq!(chunks.len(), 4);

        let tail = chunks.next_back().expect("tail chunk");
        assert_eq!(tail.as_slice(), &[9]);
        let head = chunks.next().expect("head chunk");
        assert_eq!(head.as_slice(), &[0, 1, 2]);
        let second_back = chunks.next_back().expect("second back chunk");
        assert_eq!(second_back.as_slice(), &[6, 7, 8]);
        let remaining = chunks.next().expect("middle chunk");
        assert_eq!(remaining.as_slice(), &[3, 4, 5]);

        assert!(chunks.next().is_none());
        assert!(chunks.next_back().is_none());
        assert!(chunks.next().is_none());
    });
}

#[test]
fn shard_chunks_nth_nth_back_and_fold_match_reference() {
    brand_scope(|_token| {
        for len in 0usize..=20 {
            for chunk in 1usize..=8 {
                let reference: Vec<Vec<usize>> = (0..len)
                    .collect::<Vec<_>>()
                    .chunks(chunk)
                    .map(<[usize]>::to_vec)
                    .collect();

                // Verify forward `nth` and exact remaining count / fusion.
                for n in 0..=(reference.len() + 2) {
                    let mut cells: Vec<MelinoeCell<'_, usize>> =
                        (0..len).map(MelinoeCell::new).collect();
                    let mut iter = WriterShard::new(&mut cells).chunks(chunk);
                    let got = iter.nth(n).map(|s| s.as_slice().to_vec());
                    let expected = reference.get(n).cloned();
                    assert_eq!(got, expected, "nth({n}) len={len} chunk={chunk}");
                    let rest: Vec<Vec<usize>> = iter.map(|s| s.as_slice().to_vec()).collect();
                    let expected_rest = if n < reference.len() {
                        reference[(n + 1)..].to_vec()
                    } else {
                        Vec::new()
                    };
                    assert_eq!(rest, expected_rest, "nth({n}) rest len={len} chunk={chunk}");
                }

                // Verify backward `nth_back` and exact remaining count / fusion.
                for n in 0..=(reference.len() + 2) {
                    let mut cells: Vec<MelinoeCell<'_, usize>> =
                        (0..len).map(MelinoeCell::new).collect();
                    let mut iter = WriterShard::new(&mut cells).chunks(chunk);
                    let got = iter.nth_back(n).map(|s| s.as_slice().to_vec());
                    let expected = reference
                        .len()
                        .checked_sub(n + 1)
                        .map(|idx| reference[idx].clone());
                    assert_eq!(got, expected, "nth_back({n}) len={len} chunk={chunk}");
                    let rest: Vec<Vec<usize>> = iter.map(|s| s.as_slice().to_vec()).collect();
                    let expected_rest = reference
                        .len()
                        .checked_sub(n + 1)
                        .map_or_else(Vec::new, |idx| reference[..idx].to_vec());
                    assert_eq!(
                        rest, expected_rest,
                        "nth_back({n}) rest len={len} chunk={chunk}"
                    );
                }

                // Verify `nth(usize::MAX)` / `nth_back(usize::MAX)` fuse cleanly.
                let mut cells: Vec<MelinoeCell<'_, usize>> =
                    (0..len).map(MelinoeCell::new).collect();
                let mut fwd = WriterShard::new(&mut cells).chunks(chunk);
                assert!(fwd.nth(usize::MAX).is_none());
                assert_eq!(fwd.len(), 0);
                assert!(fwd.next().is_none());

                let mut bwd = WriterShard::new(&mut cells).chunks(chunk);
                assert!(bwd.nth_back(usize::MAX).is_none());
                assert_eq!(bwd.len(), 0);
                assert!(bwd.next_back().is_none());

                // Verify `fold` and `rfold`.
                let folded: Vec<Vec<usize>> =
                    WriterShard::new(&mut cells)
                        .chunks(chunk)
                        .fold(Vec::new(), |mut acc, s| {
                            acc.push(s.as_slice().to_vec());
                            acc
                        });
                assert_eq!(folded, reference, "fold len={len} chunk={chunk}");

                let rfolded: Vec<Vec<usize>> =
                    WriterShard::new(&mut cells)
                        .chunks(chunk)
                        .rfold(Vec::new(), |mut acc, s| {
                            acc.push(s.as_slice().to_vec());
                            acc
                        });
                let mut rev_ref = reference;
                rev_ref.reverse();
                assert_eq!(rfolded, rev_ref, "rfold len={len} chunk={chunk}");
            }
        }
    });
}

#[test]
fn shard_chunks_interleaved_front_and_back_skipping_matches_reference() {
    use std::collections::VecDeque;

    brand_scope(|_token| {
        for len in 0..=20 {
            for chunk in 1..=8 {
                let values: Vec<usize> = (0..len).collect();
                let mut cells: Vec<MelinoeCell<'_, usize>> =
                    values.iter().copied().map(MelinoeCell::new).collect();
                let mut iter = WriterShard::new(&mut cells).chunks(chunk);
                let mut expected: VecDeque<Vec<usize>> =
                    values.chunks(chunk).map(<[usize]>::to_vec).collect();

                // Deterministic mix of front/back `next` and `nth` operations.
                let mut step = 0usize;
                while !expected.is_empty() {
                    assert_eq!(
                        iter.len(),
                        expected.len(),
                        "len={len} chunk={chunk} step={step}"
                    );
                    assert_eq!(iter.size_hint(), (expected.len(), Some(expected.len())));
                    match step % 4 {
                        0 => {
                            assert_eq!(
                                iter.next().map(|s| s.as_slice().to_vec()),
                                expected.pop_front()
                            );
                        }
                        1 => {
                            assert_eq!(
                                iter.next_back().map(|s| s.as_slice().to_vec()),
                                expected.pop_back()
                            );
                        }
                        2 => {
                            let n = (step / 4) % 3;
                            let exp = if n < expected.len() {
                                for _ in 0..n {
                                    expected.pop_front();
                                }
                                expected.pop_front()
                            } else {
                                expected.clear();
                                None
                            };
                            assert_eq!(iter.nth(n).map(|s| s.as_slice().to_vec()), exp);
                        }
                        _ => {
                            let n = (step / 4) % 3;
                            let exp = if n < expected.len() {
                                for _ in 0..n {
                                    expected.pop_back();
                                }
                                expected.pop_back()
                            } else {
                                expected.clear();
                                None
                            };
                            assert_eq!(iter.nth_back(n).map(|s| s.as_slice().to_vec()), exp);
                        }
                    }
                    step += 1;
                }
                assert_eq!(iter.len(), 0);
                assert!(iter.next().is_none());
                assert!(iter.next_back().is_none());
            }
        }
    });
}
