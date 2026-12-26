//! Value-semantic contract tests for `melinoe::collections::BrandedVec`.
//!
//! The harness checks Melinoe permit-gated access, zero-copy slice layout, and
//! conditional `Cow` borrow/retain behavior.
// Test item names are behavior specifications; public API documentation is
// enforced on the library crate.
#![allow(missing_docs)]

extern crate alloc;

use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::cell::Cell;

#[cfg(feature = "std")]
use melinoe::collections::with_generated;
use melinoe::collections::BrandedVec;
#[cfg(feature = "std")]
use melinoe::sync::PartitionPlan;
use melinoe::{brand_scope, Borrowed, CellSliceExt, Retained};

#[derive(Debug, Eq, PartialEq)]
struct CountedClone<'a> {
    value: u32,
    clones: &'a Cell<usize>,
}

impl Clone for CountedClone<'_> {
    fn clone(&self) -> Self {
        self.clones.set(self.clones.get() + 1);
        Self {
            value: self.value,
            clones: self.clones,
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn with_generated_keeps_brand_scoped_through_parallel_mutation() {
    let checksum = with_generated(
        8,
        |index| index * index,
        |mut values, mut token| {
            #[cfg(feature = "std")]
            values.partition_for_each_mut_with(PartitionPlan::chunk_size(2), |_, shard| {
                for value in shard {
                    *value += 1;
                }
            });

            values.as_slice(&mut token).iter().sum::<usize>()
        },
    );

    assert_eq!(checksum, 148);
}

#[test]
fn from_fn_generates_indexed_values() {
    brand_scope(|token| {
        let values = BrandedVec::from_fn(5, |index| index * 3);
        assert_eq!(values.as_slice(&token), &[0, 3, 6, 9, 12]);
    });
}

#[test]
fn slice_access_is_value_semantic_and_zero_copy() {
    brand_scope(|mut token| {
        let mut values = BrandedVec::with_capacity(4);
        values.extend([10_u32, 20, 30, 40]);

        values.as_mut_slice(&mut token)[2] = 300;

        let snapshot = token.share();
        let slice = values.as_slice(snapshot);
        let cell_ptr = values.as_cells().as_ptr().cast::<u32>();

        assert_eq!(slice, &[10, 20, 300, 40]);
        assert_eq!(slice.as_ptr(), cell_ptr);
        assert_eq!(values.len(), 4);
        assert_eq!(values.capacity(), 4);
    });
}

#[test]
fn element_access_uses_melinoe_permits() {
    brand_scope(|mut token| {
        let values = [1_i32, 2, 3].into_iter().collect::<BrandedVec<_>>();

        {
            let Some(mut middle) = values.get_mut(1, &mut token) else {
                panic!("index 1 must exist in a three-element vector")
            };
            *middle = 22;
        }

        let first = match values.get(0, &token) {
            Some(value) => *value,
            None => panic!("index 0 must exist in a three-element vector"),
        };

        assert_eq!(first, 1);
        assert_eq!(values.as_slice(&token), &[1, 22, 3]);
    });
}

#[test]
fn cow_policies_preserve_borrow_or_clone_contract() {
    brand_scope(|token| {
        let clones = Cell::new(0);
        let values = [
            CountedClone {
                value: 1,
                clones: &clones,
            },
            CountedClone {
                value: 2,
                clones: &clones,
            },
        ]
        .into_iter()
        .collect::<BrandedVec<_>>();

        let borrowed = values.cow_with(&token, Borrowed);
        let borrowed_ptr = match &borrowed {
            Cow::Borrowed(slice) => slice.as_ptr(),
            Cow::Owned(_) => panic!("Borrowed policy must not allocate"),
        };
        assert_eq!(borrowed_ptr, values.as_slice(&token).as_ptr());
        assert_eq!(clones.get(), 0);

        let retained = values.cow_with(&token, Retained);
        match &retained {
            Cow::Borrowed(_) => panic!("Retained policy must allocate owned storage"),
            Cow::Owned(owned) => {
                assert_eq!(
                    owned.iter().map(|item| item.value).collect::<Vec<_>>(),
                    [1, 2]
                );
                assert_ne!(owned.as_ptr(), values.as_slice(&token).as_ptr());
            }
        }
        assert_eq!(clones.get(), 2);
    });
}

#[test]
fn into_boxed_cells_preserves_branded_storage() {
    brand_scope(|token| {
        let values = [5_u8, 8, 13].into_iter().collect::<BrandedVec<_>>();
        let cells = values.into_boxed_cells();
        assert_eq!(cells.borrow_slice(&token), &[5, 8, 13]);
    });
}

#[test]
fn into_vec_returns_owned_values() {
    brand_scope(|_token| {
        let values = [5_u8, 8, 13].into_iter().collect::<BrandedVec<_>>();
        assert_eq!(values.into_vec(), [5, 8, 13]);
    });
}

#[test]
fn structural_vec_operations_preserve_owned_values() {
    brand_scope(|token| {
        let mut values = [1_i32, 2, 3].into_iter().collect::<BrandedVec<_>>();

        values.insert(1, 10);
        values.swap(0, 2);
        assert_eq!(values.as_slice(&token), &[2, 10, 1, 3]);

        let removed = values.remove(1);
        assert_eq!(removed, 10);
        assert_eq!(values.as_slice(&token), &[2, 1, 3]);

        let swapped = values.swap_remove(0);
        assert_eq!(swapped, 2);
        assert_eq!(values.as_slice(&token), &[3, 1]);

        values.resize_with(5, || 9);
        values.retain_mut(|value| {
            *value += 1;
            *value != 10
        });
        assert_eq!(values.as_slice(&token), &[4, 2]);

        assert_eq!(values.pop(), Some(2));
        values.truncate(0);
        assert_eq!(values.pop(), None);
        assert_eq!(values.as_slice(&token), &[]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_for_each_mut_writes_disjoint_shards() {
    brand_scope(|token| {
        let mut values = [0_usize; 8].into_iter().collect::<BrandedVec<_>>();

        values.partition_for_each_mut_with(PartitionPlan::chunk_size(2), |start, shard| {
            for (offset, value) in shard.iter_mut().enumerate() {
                *value = start + offset;
            }
        });

        assert_eq!(values.as_slice(&token), &[0, 1, 2, 3, 4, 5, 6, 7]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_mut_returns_partition_order_results() {
    brand_scope(|token| {
        let mut values = [1_usize, 1, 1, 1, 1, 1]
            .into_iter()
            .collect::<BrandedVec<_>>();

        let lengths =
            values.partition_map_mut_with(PartitionPlan::chunk_size(2), |start, shard| {
                for value in shard.iter_mut() {
                    *value += start;
                }
                shard.len()
            });

        assert_eq!(lengths, [2, 2, 2]);
        assert_eq!(values.as_slice(&token), &[1, 1, 3, 3, 5, 5]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_reads_shared_shards_in_order() {
    brand_scope(|token| {
        let values = (0_usize..10).collect::<BrandedVec<_>>();

        let sums =
            values.partition_map_with(&token, PartitionPlan::chunk_size(4), |start, shard| {
                assert_eq!(start % 4, 0);
                shard.iter().sum::<usize>()
            });

        assert_eq!(sums, [6, 22, 17]);
        assert_eq!(values.as_slice(&token), &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_for_each_reads_all_shared_shards() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static VISITED: AtomicUsize = AtomicUsize::new(0);
    VISITED.store(0, Ordering::SeqCst);

    brand_scope(|token| {
        let values = [1_usize, 2, 3, 4, 5, 6]
            .into_iter()
            .collect::<BrandedVec<_>>();

        values.partition_for_each_with(&token, PartitionPlan::chunk_size(2), |_start, shard| {
            VISITED.fetch_add(shard.iter().sum::<usize>(), Ordering::SeqCst);
        });

        assert_eq!(VISITED.load(Ordering::SeqCst), 21);
        assert_eq!(values.as_slice(&token), &[1, 2, 3, 4, 5, 6]);
    });
}

#[test]
fn new_vec_apis_drain_split_off_append() {
    brand_scope(|token| {
        let mut values = [1_i32, 2, 3, 4, 5].into_iter().collect::<BrandedVec<_>>();

        // test drain
        {
            let drained: Vec<i32> = values.drain(1..4).collect();
            assert_eq!(drained, [2, 3, 4]);
            assert_eq!(values.as_slice(&token), &[1, 5]);
        }

        // test split_off
        let mut other = values.split_off(1);
        assert_eq!(values.as_slice(&token), &[1]);
        assert_eq!(other.as_slice(&token), &[5]);

        // test append
        values.append(&mut other);
        assert_eq!(values.as_slice(&token), &[1, 5]);
        assert_eq!(other.as_slice(&token), &[]);
    });
}

#[test]
fn test_zero_copy_conversions_preserve_buffer_pointer() {
    brand_scope(|token| {
        let mut original = Vec::with_capacity(10);
        original.extend([42_i32, 43, 44]);
        let original_ptr = original.as_ptr();

        let branded = BrandedVec::from(original);
        assert_eq!(branded.len(), 3);
        assert_eq!(branded.capacity(), 10);
        assert_eq!(branded.as_slice(&token), &[42, 43, 44]);

        let converted = branded.into_vec();
        assert_eq!(converted.len(), 3);
        assert_eq!(converted.capacity(), 10);
        assert_eq!(converted.as_ptr(), original_ptr);
        assert_eq!(converted, &[42, 43, 44]);
    });
}

#[test]
fn test_branded_vec_clone_with() {
    brand_scope(|token| {
        let values = [10_i32, 20, 30].into_iter().collect::<BrandedVec<_>>();
        let cloned = values.clone_with(&token);
        assert_eq!(cloned.len(), 3);
        assert_eq!(cloned.as_slice(&token), &[10, 20, 30]);
    });
}

#[test]
fn get_mut_slice_and_reserve_exact() {
    brand_scope(|token| {
        let mut values = BrandedVec::new();
        values.reserve_exact(4);
        assert!(values.capacity() >= 4);
        values.extend([1_u32, 2, 3, 4]);
        let slice = values.get_mut_slice();
        slice[1] = 20;
        slice[3] = 40;
        assert_eq!(values.as_slice(&token), &[1, 20, 3, 40]);
    });
}

#[test]
fn from_elem_boxed_slice_shrink_to_extend_and_resize() {
    brand_scope(|token| {
        let mut values = BrandedVec::from_elem(0_u32, 4);
        assert_eq!(values.as_slice(&token), &[0, 0, 0, 0]);

        values.extend_from_slice(&[1, 2, 3]);
        assert_eq!(values.as_slice(&token), &[0, 0, 0, 0, 1, 2, 3]);

        values.resize(9, 7);
        assert_eq!(values.as_slice(&token), &[0, 0, 0, 0, 1, 2, 3, 7, 7]);

        values.reserve(64);
        let expanded_cap = values.capacity();
        values.truncate(3);
        values.shrink_to(8);
        assert!(values.capacity() >= 8 && values.capacity() <= expanded_cap);

        let boxed = values.into_boxed_slice();
        let boxed_ptr = boxed.as_ptr();
        assert_eq!(&*boxed, &[0, 0, 0]);

        let roundtrip = BrandedVec::from(boxed);
        assert_eq!(roundtrip.as_slice(&token).as_ptr(), boxed_ptr);
        assert_eq!(roundtrip.as_slice(&token), &[0, 0, 0]);
    });
}

#[test]
fn branded_drain_supports_fold_rfold_and_fused() {
    use core::iter::FusedIterator;

    fn assert_fused<I: FusedIterator>(_: &I) {}

    brand_scope(|token| {
        let mut values = (1_i32..=6).collect::<BrandedVec<_>>();
        let mut drain = values.drain(1..5);
        assert_fused(&drain);
        assert_eq!(drain.len(), 4);
        assert_eq!(drain.next(), Some(2));
        assert_eq!(drain.next_back(), Some(5));
        assert_eq!(drain.len(), 2);
        let folded = drain.fold(0, |acc, v| acc * 10 + v);
        assert_eq!(folded, 34);
        assert_eq!(values.as_slice(&token), &[1, 6]);

        let mut values = (1_i32..=4).collect::<BrandedVec<_>>();
        let rfolded = values.drain(..).rfold(0, |acc, v| acc * 10 + v);
        assert_eq!(rfolded, 4321);

        let mut empty_drain = values.drain(..);
        assert_eq!(empty_drain.next(), None);
        assert_eq!(empty_drain.next(), None);
    });
}

#[cfg(feature = "std")]
#[test]
fn extend_from_slice_panic_restores_vec_without_leak_or_double_drop() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LIVE: AtomicUsize = AtomicUsize::new(0);

    struct PanicOnThird<'a> {
        id: usize,
        clones_left: &'a Cell<usize>,
    }

    impl Clone for PanicOnThird<'_> {
        fn clone(&self) -> Self {
            let left = self.clones_left.get();
            assert!(left != 0, "clone failure");
            self.clones_left.set(left - 1);
            LIVE.fetch_add(1, Ordering::Relaxed);
            Self {
                id: self.id,
                clones_left: self.clones_left,
            }
        }
    }

    impl Drop for PanicOnThird<'_> {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }

    LIVE.store(0, Ordering::Relaxed);
    let clones_left = Cell::new(2);
    let source = [
        PanicOnThird {
            id: 10,
            clones_left: &clones_left,
        },
        PanicOnThird {
            id: 20,
            clones_left: &clones_left,
        },
        PanicOnThird {
            id: 30,
            clones_left: &clones_left,
        },
    ];
    LIVE.fetch_add(3, Ordering::Relaxed);

    brand_scope(|token| {
        let mut values = BrandedVec::new();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            values.extend_from_slice(&source);
        }));
        assert!(res.is_err());
        assert_eq!(values.len(), 2);
        assert_eq!(values.as_slice(&token)[0].id, 10);
        assert_eq!(values.as_slice(&token)[1].id, 20);
        assert_eq!(LIVE.load(Ordering::Relaxed), 5);
    });
    drop(source);
    assert_eq!(LIVE.load(Ordering::Relaxed), 0);
}

#[cfg(feature = "std")]
#[test]
fn branded_vec_static_executor_partition_methods() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    use melinoe::sync::{FixedChunk, FixedParts, ParallelExecutor};

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    struct InlineExec;

    // SAFETY: invokes every index in `0..num_tasks` exactly once on the calling
    // thread and returns only after all invocations complete.
    unsafe impl ParallelExecutor for InlineExec {
        unsafe fn run_indexed(num_tasks: usize, task: unsafe fn(usize, *mut ()), context: *mut ()) {
            for index in 0..num_tasks {
                CALLS.fetch_add(1, Ordering::Relaxed);
                // SAFETY: forwarded from caller with unique `index`.
                unsafe {
                    task(index, context);
                }
            }
        }
    }

    CALLS.store(0, Ordering::Relaxed);
    brand_scope(|token| {
        let mut values = BrandedVec::from_elem(0_usize, 12);
        values.partition_for_each_mut_on::<InlineExec, _>(FixedParts::<3>, |start, shard| {
            for (offset, slot) in shard.iter_mut().enumerate() {
                *slot = start + offset;
            }
        });
        assert_eq!(CALLS.load(Ordering::Relaxed), 3);

        let lens =
            values.partition_map_mut_on::<InlineExec, _, _>(FixedChunk::<4>, |start, shard| {
                for slot in shard.iter_mut() {
                    *slot += start;
                }
                shard.len()
            });
        assert_eq!(lens, [4, 4, 4]);
        assert_eq!(CALLS.load(Ordering::Relaxed), 6);

        let sums =
            values.partition_map_on::<InlineExec, _, _, _>(&token, FixedChunk::<4>, |_, shard| {
                shard.iter().sum::<usize>()
            });
        assert_eq!(sums, [6, 38, 70]);
        assert_eq!(CALLS.load(Ordering::Relaxed), 9);

        let visited = AtomicUsize::new(0);
        values.partition_for_each_on::<InlineExec, _, _>(&token, FixedParts::<3>, |_, shard| {
            visited.fetch_add(shard.iter().sum::<usize>(), Ordering::Relaxed);
        });
        assert_eq!(visited.load(Ordering::Relaxed), 114);
        assert_eq!(CALLS.load(Ordering::Relaxed), 12);
    });
}

#[test]
fn branded_drain_supports_nth_and_nth_back() {
    brand_scope(|token| {
        let mut values = (0_i32..8).collect::<BrandedVec<_>>();
        {
            let mut drain = values.drain(1..7);
            assert_eq!(drain.nth(1), Some(2));
            assert_eq!(drain.nth_back(1), Some(5));
            assert_eq!(drain.len(), 2);
            assert_eq!(drain.next_back(), Some(4));
            assert_eq!(drain.nth_back(3), None);
        }
        assert_eq!(values.as_slice(&token), &[0, 7]);
    });
}

#[cfg(feature = "std")]
#[test]
fn branded_drain_nth_drops_skipped_and_survives_drop_panic() {
    use core::sync::atomic::{AtomicUsize, Ordering};

    static DROPS: AtomicUsize = AtomicUsize::new(0);

    struct TrackDrop {
        id: usize,
        panic_on_drop: bool,
    }

    impl Drop for TrackDrop {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Ordering::Relaxed);
            assert!(!self.panic_on_drop, "drop panic at {}", self.id);
        }
    }

    DROPS.store(0, Ordering::Relaxed);
    brand_scope(|token| {
        let mut values = (0..6)
            .map(|id| TrackDrop {
                id,
                panic_on_drop: id == 2,
            })
            .collect::<BrandedVec<_>>();

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut drain = values.drain(1..5);
            // Skips ids 1 and 2 (panics while dropping id 2 inside `nth`).
            let _ = drain.nth(2);
        }))
        .is_err();
        assert!(panicked);
        // Drain drop glue cleans up remaining drained elements (ids 1..5 = 4 drops).
        assert_eq!(DROPS.load(Ordering::Relaxed), 4);
        let remaining: Vec<usize> = values.as_slice(&token).iter().map(|v| v.id).collect();
        assert_eq!(remaining, vec![0, 5]);
    });
    assert_eq!(DROPS.load(Ordering::Relaxed), 6);
}
