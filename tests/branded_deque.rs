//! Value-semantic contract tests for `melinoe::collections::BrandedVecDeque`.
//!
//! The harness checks Melinoe permit-gated access, zero-copy split slice layout,
//! and double-ended queue properties.
#![allow(missing_docs)]

extern crate alloc;

use alloc::collections::VecDeque;
use melinoe::brand_scope;
use melinoe::collections::BrandedVecDeque;

fn wrapped_branded_queue<'brand, T>(
    first: impl IntoIterator<Item = T>,
    drop_front: usize,
    tail: impl IntoIterator<Item = T>,
) -> BrandedVecDeque<'brand, T> {
    let mut deque = BrandedVecDeque::with_capacity(8);
    for value in first {
        deque.push_back(value);
    }
    for _ in 0..drop_front {
        deque.pop_front();
    }
    for value in tail {
        deque.push_back(value);
    }
    deque
}

#[cfg(feature = "std")]
fn wrapped_three_three_queue<'brand>() -> BrandedVecDeque<'brand, usize> {
    wrapped_branded_queue(0_usize..8, 5, 8_usize..11)
}

#[test]
fn double_ended_operations_preserve_logical_ordering() {
    brand_scope(|token| {
        let mut deque = BrandedVecDeque::new();
        assert!(deque.is_empty());
        assert_eq!(deque.len(), 0);

        deque.push_back(10_i32);
        deque.push_front(20);
        deque.push_back(30);
        deque.push_front(40);

        // Logical layout should be: [40, 20, 10, 30]
        assert_eq!(deque.len(), 4);
        assert!(!deque.is_empty());

        let (s1, s2) = deque.as_slices(&token);
        let mut combined = VecDeque::new();
        combined.extend(s1.iter().copied());
        combined.extend(s2.iter().copied());
        assert_eq!(combined, &[40, 20, 10, 30]);

        assert_eq!(deque.pop_front(), Some(40));
        assert_eq!(deque.pop_back(), Some(30));
        assert_eq!(deque.len(), 2);

        assert_eq!(deque.pop_front(), Some(20));
        assert_eq!(deque.pop_back(), Some(10));
        assert_eq!(deque.pop_front(), None);
        assert_eq!(deque.pop_back(), None);
    });
}

#[test]
fn element_access_uses_melinoe_permits() {
    brand_scope(|mut token| {
        let mut deque = BrandedVecDeque::new();
        deque.push_back(1_u8);
        deque.push_back(2);
        deque.push_back(3);

        {
            let Some(mut middle) = deque.get_mut(1, &mut token) else {
                panic!("index 1 must exist")
            };
            *middle = 20;
        }

        let first = match deque.get(0, &token) {
            Some(val) => *val,
            None => panic!("index 0 must exist"),
        };

        assert_eq!(first, 1);
        let (s1, s2) = deque.as_slices(&token);
        assert_eq!(s1, &[1, 20, 3]);
        assert_eq!(s2, &[]);
    });
}

#[test]
fn split_slice_access_supports_mutations_under_write_permit() {
    brand_scope(|mut token| {
        let mut deque = BrandedVecDeque::with_capacity(8);
        // Force the ring buffer to wrap around by pushing/popping
        for i in 0..6 {
            deque.push_back(i);
        }
        for _ in 0..3 {
            deque.pop_front();
        }
        for i in 6..9 {
            deque.push_back(i);
        }

        // Logical queue should have values: [3, 4, 5, 6, 7, 8]
        // In VecDeque, this typically splits into two contiguous slice segments.
        assert_eq!(deque.len(), 6);

        {
            let (s1, s2) = deque.as_mut_slices(&mut token);
            for val in s1.iter_mut() {
                *val += 100;
            }
            for val in s2.iter_mut() {
                *val += 100;
            }
        }

        let (s1, s2) = deque.as_slices(&token);
        let mut result = alloc::vec::Vec::new();
        result.extend(s1.iter().copied());
        result.extend(s2.iter().copied());
        assert_eq!(result, &[103, 104, 105, 106, 107, 108]);
    });
}

#[test]
fn structural_vecdeque_operations() {
    brand_scope(|token| {
        let mut deque = [100_i32, 200, 300]
            .into_iter()
            .collect::<BrandedVecDeque<_>>();
        assert_eq!(deque.len(), 3);
        assert!(deque.capacity() >= 3);

        deque.swap(0, 2);
        let (s1, _) = deque.as_slices(&token);
        assert_eq!(s1[0], 300);
        assert_eq!(s1[2], 100);

        deque.reserve(10);
        assert!(deque.capacity() >= 13);

        deque.truncate(2);
        assert_eq!(deque.len(), 2);

        deque.clear();
        assert_eq!(deque.len(), 0);
        assert!(deque.is_empty());
    });
}

#[test]
fn new_deque_apis_drain_split_off_append_retain_mut_extend() {
    brand_scope(|token| {
        let mut deque = [1_i32, 2, 3, 4, 5]
            .into_iter()
            .collect::<BrandedVecDeque<_>>();

        // test drain
        {
            let drained: alloc::vec::Vec<i32> = deque.drain(1..4).collect();
            assert_eq!(drained, [2, 3, 4]);
            let (s1, s2) = deque.as_slices(&token);
            assert_eq!(s1, &[1, 5]);
            assert_eq!(s2, &[]);
        }

        // test split_off
        let mut other = deque.split_off(1);
        let (s1, _) = deque.as_slices(&token);
        assert_eq!(s1, &[1]);
        let (o1, _) = other.as_slices(&token);
        assert_eq!(o1, &[5]);

        // test append
        deque.append(&mut other);
        let (s1, _) = deque.as_slices(&token);
        assert_eq!(s1, &[1, 5]);
        let (o1, _) = other.as_slices(&token);
        assert_eq!(o1, &[]);

        // test retain_mut
        deque.retain_mut(|x| {
            *x += 1;
            *x != 6
        });
        let (s1, _) = deque.as_slices(&token);
        assert_eq!(s1, &[2]);

        // test extend
        deque.extend([10, 20]);
        let (s1, _) = deque.as_slices(&token);
        assert_eq!(s1, &[2, 10, 20]);
    });
}

#[test]
fn test_branded_deque_into_iterator() {
    let mut deque = BrandedVecDeque::new();
    deque.push_back(100_i32);
    deque.push_back(200);
    deque.push_front(50);

    let collected: alloc::vec::Vec<i32> = deque.into_iter().collect();
    assert_eq!(collected, &[50, 100, 200]);
}

#[test]
fn test_zero_copy_vec_deque_conversions() {
    let mut original = VecDeque::with_capacity(10);
    original.push_back(42_i32);
    original.push_back(43);
    original.push_front(41);

    let cap_before = original.capacity();

    let branded = BrandedVecDeque::from(original);
    assert_eq!(branded.len(), 3);
    assert_eq!(branded.capacity(), cap_before);

    let converted = branded.into_vec_deque();
    assert_eq!(converted.len(), 3);
    assert_eq!(converted.capacity(), cap_before);
    assert_eq!(
        converted.into_iter().collect::<alloc::vec::Vec<_>>(),
        &[41, 42, 43]
    );

    // Wrapped VecDeque round-trip preserves logical order and capacity.
    let mut wrapped = VecDeque::with_capacity(8);
    for i in 0..6 {
        wrapped.push_back(i);
    }
    for _ in 0..3 {
        wrapped.pop_front();
    }
    for i in 6..9 {
        wrapped.push_back(i);
    }
    let wrapped_cap = wrapped.capacity();
    let branded_wrapped = BrandedVecDeque::from(wrapped);
    assert_eq!(branded_wrapped.len(), 6);
    assert_eq!(branded_wrapped.capacity(), wrapped_cap);
    let back = branded_wrapped.into_vec_deque();
    assert_eq!(back.capacity(), wrapped_cap);
    assert_eq!(
        back.into_iter().collect::<alloc::vec::Vec<_>>(),
        &[3, 4, 5, 6, 7, 8]
    );
}

#[cfg(feature = "std")]
#[test]
fn partition_map_reads_wrapped_deque_correctly() {
    use melinoe::sync::PartitionPlan;
    brand_scope(|token| {
        let mut deque = BrandedVecDeque::with_capacity(8);
        for i in 0..6 {
            deque.push_back(i);
        }
        for _ in 0..3 {
            deque.pop_front();
        }
        for i in 6..9 {
            deque.push_back(i);
        }
        // Logical queue should have values: [3, 4, 5, 6, 7, 8]
        assert_eq!(deque.len(), 6);

        let sums =
            deque.partition_map_with(&token, PartitionPlan::chunk_size(2), |start, shard| {
                (start, shard.iter().sum::<usize>())
            });

        // The first slice of len 5 is partitioned into: chunk 1 (offset 0, len 2, sum 3+4=7), chunk 2 (offset 2, len 2, sum 5+6=11), chunk 3 (offset 4, len 1, sum 7).
        // The second slice of len 1 is partitioned into: chunk 1 (offset 5, len 1, sum 8).
        assert_eq!(sums, vec![(0, 7), (2, 11), (4, 7), (5, 8)]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_for_each_reads_all_shared_shards() {
    use melinoe::sync::PartitionPlan;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static VISITED: AtomicUsize = AtomicUsize::new(0);
    VISITED.store(0, Ordering::SeqCst);

    brand_scope(|token| {
        let mut original = VecDeque::new();
        original.extend([1_usize, 2, 3, 4, 5, 6]);
        let deque = BrandedVecDeque::from(original);

        deque.partition_for_each_with(&token, PartitionPlan::chunk_size(2), |_start, shard| {
            VISITED.fetch_add(shard.iter().sum::<usize>(), Ordering::SeqCst);
        });

        assert_eq!(VISITED.load(Ordering::SeqCst), 21);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_contiguous_deque_correctness() {
    use melinoe::sync::PartitionPlan;
    brand_scope(|token| {
        let mut original = VecDeque::new();
        original.extend([10_usize, 20, 30, 40]);
        let deque = BrandedVecDeque::from(original);

        // Deque is contiguous, s2 should be empty and skipped.
        let sums =
            deque.partition_map_with(&token, PartitionPlan::chunk_size(2), |start, shard| {
                (start, shard.iter().sum::<usize>())
            });

        assert_eq!(sums, vec![(0, 30), (2, 70)]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_uses_one_logical_plan_for_contiguous_deque() {
    use melinoe::sync::PartitionPlan;

    brand_scope(|token| {
        let deque = (0_usize..6).collect::<BrandedVecDeque<_>>();
        let (front, back) = deque.as_slices(&token);
        assert_eq!(front, &[0, 1, 2, 3, 4, 5]);
        assert_eq!(back, &[]);

        let shards = deque.partition_map_with(&token, PartitionPlan::parts(2), |start, shard| {
            (start, shard.to_vec())
        });

        assert_eq!(shards, vec![(0, vec![0, 1, 2]), (3, vec![3, 4, 5])]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_uses_one_logical_plan_for_wrapped_deque() {
    use melinoe::sync::PartitionPlan;

    brand_scope(|token| {
        let deque = wrapped_three_three_queue();
        let (front, back) = deque.as_slices(&token);
        assert_eq!(front, &[5, 6, 7]);
        assert_eq!(back, &[8, 9, 10]);
        assert!(!back.is_empty());

        let shards = deque.partition_map_with(&token, PartitionPlan::parts(2), |start, shard| {
            (start, shard.to_vec())
        });

        assert_eq!(shards, vec![(0, vec![5, 6, 7]), (3, vec![8, 9, 10])]);
    });
}

#[test]
fn test_branded_deque_cow_boundary_helpers() {
    use alloc::borrow::Cow;
    use melinoe::RetainDecision;

    brand_scope(|token| {
        // 1. Contiguous case (no wrap-around)
        let mut original = VecDeque::new();
        original.extend([1_i32, 2, 3]);
        let deque = BrandedVecDeque::from(original);

        let cow = deque.borrow_cow(&token);
        assert!(matches!(cow, Cow::Borrowed(_)));
        assert_eq!(&*cow, &[1, 2, 3]);

        let retained = deque.retain_cow(&token);
        assert!(matches!(retained, Cow::Owned(_)));
        assert_eq!(&*retained, &[1, 2, 3]);

        let cow_if_borrow = deque.cow_if(&token, RetainDecision::Borrow);
        assert!(matches!(cow_if_borrow, Cow::Borrowed(_)));

        let cow_if_retain = deque.cow_if(&token, RetainDecision::Retain);
        assert!(matches!(cow_if_retain, Cow::Owned(_)));

        // 2. Wrapped case (force wrap-around)
        // Logical queue: [3, 4, 5, 6, 7, 8]
        let deque_wrapped = wrapped_branded_queue(0_i32..6, 3, 6..9);
        let (_, back) = deque_wrapped.as_slices(&token);
        assert!(!back.is_empty());

        let cow_wrapped = deque_wrapped.borrow_cow(&token);
        // Wrapped deques must allocate and return Cow::Owned
        assert!(matches!(cow_wrapped, Cow::Owned(_)));
        assert_eq!(&*cow_wrapped, &[3, 4, 5, 6, 7, 8]);
    });
}

#[test]
fn contiguous_cow_borrows_preserve_pointer_identity_and_retained_cow_owns() {
    use alloc::borrow::Cow;

    brand_scope(|token| {
        let deque = [11_i32, 13, 17, 19]
            .into_iter()
            .collect::<BrandedVecDeque<_>>();
        let (front, back) = deque.as_slices(&token);
        assert_eq!(front, &[11, 13, 17, 19]);
        assert_eq!(back, &[]);

        let borrowed = deque.borrow_cow(&token);
        match borrowed {
            Cow::Borrowed(values) => {
                assert_eq!(values, &[11, 13, 17, 19]);
                assert_eq!(values.as_ptr(), front.as_ptr());
            }
            Cow::Owned(values) => panic!("contiguous borrow_cow must borrow, got {values:?}"),
        }

        let retained = deque.retain_cow(&token);
        match retained {
            Cow::Owned(values) => {
                assert_eq!(values, &[11, 13, 17, 19]);
                assert_ne!(values.as_ptr(), front.as_ptr());
            }
            Cow::Borrowed(values) => panic!("retain_cow must own, got {values:?}"),
        }
    });
}

#[test]
fn test_branded_deque_cow_with() {
    use alloc::borrow::Cow;
    use melinoe::{Borrowed, Retained};

    brand_scope(|token| {
        // 1. Contiguous case
        let mut original = VecDeque::new();
        original.extend([10_i32, 20, 30]);
        let deque = BrandedVecDeque::from(original);

        let cow_borrowed = deque.cow_with(&token, Borrowed);
        assert!(matches!(cow_borrowed, Cow::Borrowed(_)));
        assert_eq!(&*cow_borrowed, &[10, 20, 30]);

        let cow_retained = deque.cow_with(&token, Retained);
        assert!(matches!(cow_retained, Cow::Owned(_)));
        assert_eq!(&*cow_retained, &[10, 20, 30]);

        // 2. Wrapped case
        let deque_wrapped = wrapped_branded_queue(0_i32..6, 3, 6..9);
        let (_, back) = deque_wrapped.as_slices(&token);
        assert!(!back.is_empty());

        let cow_borrowed_wrapped = deque_wrapped.cow_with(&token, Borrowed);
        // Wrapped must allocate and return Cow::Owned
        assert!(matches!(cow_borrowed_wrapped, Cow::Owned(_)));
        assert_eq!(&*cow_borrowed_wrapped, &[3, 4, 5, 6, 7, 8]);
    });
}

#[test]
fn test_branded_deque_clone_with() {
    brand_scope(|token| {
        // Empty deque.
        let empty: BrandedVecDeque<'_, i32> = BrandedVecDeque::new();
        let empty_clone = empty.clone_with(&token);
        assert!(empty_clone.is_empty());

        // Contiguous deque.
        let mut original = VecDeque::new();
        original.extend([100_i32, 200, 300]);
        let deque = BrandedVecDeque::from(original);

        let cloned = deque.clone_with(&token);
        assert_eq!(cloned.len(), 3);
        let (s1, s2) = cloned.as_slices(&token);
        assert_eq!(s1, &[100, 200, 300]);
        assert_eq!(s2, &[]);

        // Wrapped deque (both ring segments non-empty).
        let mut wrapped = BrandedVecDeque::with_capacity(6);
        for i in 0..5_i32 {
            wrapped.push_back(i);
        }
        assert_eq!(wrapped.pop_front(), Some(0));
        assert_eq!(wrapped.pop_front(), Some(1));
        wrapped.push_back(5);
        wrapped.push_back(6);
        let (ws1, ws2) = wrapped.as_slices(&token);
        assert!(!ws1.is_empty() && !ws2.is_empty());
        let wrapped_clone = wrapped.clone_with(&token);
        assert_eq!(wrapped_clone.len(), 5);
        let (cs1, cs2) = wrapped_clone.as_slices(&token);
        assert_eq!(cs1, &[2, 3, 4, 5, 6]);
        assert_eq!(cs2, &[]);
    });
}

#[test]
fn test_branded_deque_from_fn() {
    brand_scope(|token| {
        let empty: BrandedVecDeque<'_, usize> = BrandedVecDeque::from_fn(0, |i| i);
        assert!(empty.is_empty());

        let deque = BrandedVecDeque::from_fn(5, |i| i * 10);
        assert_eq!(deque.len(), 5);
        let (s1, s2) = deque.as_slices(&token);
        assert_eq!(s1, &[0, 10, 20, 30, 40]);
        assert_eq!(s2, &[]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_for_each_mut_contiguous_deque_correctness() {
    use melinoe::sync::PartitionPlan;
    brand_scope(|token| {
        let mut original = VecDeque::new();
        original.extend([0_usize; 8]);
        let mut deque = BrandedVecDeque::from(original);

        deque.partition_for_each_mut_with(PartitionPlan::chunk_size(2), |start, shard| {
            for (offset, value) in shard.iter_mut().enumerate() {
                *value = start + offset;
            }
        });

        let (s1, s2) = deque.as_slices(&token);
        assert_eq!(s1, &[0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(s2, &[]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_for_each_mut_wrapped_deque_correctness() {
    use melinoe::sync::PartitionPlan;
    brand_scope(|token| {
        // Logical queue has length 6 (all zeros)
        let mut deque = wrapped_branded_queue([0_usize; 6], 3, [0, 0, 0]);
        let (_, back) = deque.as_slices(&token);
        assert!(!back.is_empty());

        deque.partition_for_each_mut_with(PartitionPlan::chunk_size(2), |start, shard| {
            for (offset, value) in shard.iter_mut().enumerate() {
                *value = start + offset;
            }
        });

        let (s1, s2) = deque.as_slices(&token);
        let mut result = alloc::vec::Vec::new();
        result.extend(s1.iter().copied());
        result.extend(s2.iter().copied());
        assert_eq!(result, &[0, 1, 2, 3, 4, 5]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_mut_contiguous_deque_correctness() {
    use melinoe::sync::PartitionPlan;
    brand_scope(|token| {
        let mut original = VecDeque::new();
        original.extend([1_usize; 6]);
        let mut deque = BrandedVecDeque::from(original);

        let lengths = deque.partition_map_mut_with(PartitionPlan::chunk_size(2), |start, shard| {
            for value in shard.iter_mut() {
                *value += start;
            }
            shard.len()
        });

        assert_eq!(lengths, [2, 2, 2]);
        let (s1, s2) = deque.as_slices(&token);
        assert_eq!(s1, &[1, 1, 3, 3, 5, 5]);
        assert_eq!(s2, &[]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_mut_wrapped_deque_correctness() {
    use melinoe::sync::PartitionPlan;
    brand_scope(|token| {
        let mut deque = wrapped_branded_queue([1_usize; 6], 3, [1, 1, 1]);
        let (_, back) = deque.as_slices(&token);
        assert!(!back.is_empty());

        let lengths = deque.partition_map_mut_with(PartitionPlan::chunk_size(2), |start, shard| {
            for value in shard.iter_mut() {
                *value += start;
            }
            shard.len()
        });

        assert_eq!(lengths, [2, 2, 1, 1]);
        let (s1, s2) = deque.as_slices(&token);
        assert_eq!(s1, &[1, 1, 3, 3, 5]);
        assert_eq!(s2, &[6]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_mut_uses_one_logical_plan_for_contiguous_deque() {
    use melinoe::sync::PartitionPlan;

    brand_scope(|token| {
        let mut deque = [1_usize; 6].into_iter().collect::<BrandedVecDeque<_>>();

        let lengths = deque.partition_map_mut_with(PartitionPlan::parts(2), |start, shard| {
            for (offset, value) in shard.iter_mut().enumerate() {
                *value = start + offset;
            }
            shard.len()
        });

        assert_eq!(lengths, [3, 3]);
        let (front, back) = deque.as_slices(&token);
        assert_eq!(front, &[0, 1, 2, 3, 4, 5]);
        assert_eq!(back, &[]);
    });
}

#[cfg(feature = "std")]
#[test]
fn partition_map_mut_uses_one_logical_plan_for_wrapped_deque() {
    use melinoe::sync::PartitionPlan;

    brand_scope(|token| {
        let mut deque = wrapped_three_three_queue();
        let (_, back) = deque.as_slices(&token);
        assert!(!back.is_empty());

        let lengths = deque.partition_map_mut_with(PartitionPlan::parts(2), |start, shard| {
            for (offset, value) in shard.iter_mut().enumerate() {
                *value = start + offset;
            }
            shard.len()
        });

        assert_eq!(lengths, [3, 3]);
        let (front, back) = deque.as_slices(&token);
        assert_eq!(front, &[0, 1, 2]);
        assert_eq!(back, &[3, 4, 5]);
    });
}

#[test]
fn wrapped_vec_deque_round_trip_preserves_order_and_drop_count() {
    use core::cell::Cell;
    struct Track<'a>(u32, &'a Cell<usize>);
    impl Drop for Track<'_> {
        fn drop(&mut self) {
            self.1.set(self.1.get() + 1);
        }
    }
    let drops = Cell::new(0_usize);
    let mut original = VecDeque::with_capacity(8);
    for id in 0_u32..8 {
        original.push_back(Track(id, &drops));
    }
    for _ in 0..5 {
        let _ = original.pop_front();
    }
    assert_eq!(drops.get(), 5);
    for id in 8_u32..11 {
        original.push_back(Track(id, &drops));
    }
    assert!(!original.as_slices().1.is_empty());

    let branded = BrandedVecDeque::from(original);
    let mut wrapped_again = branded.into_vec_deque();
    wrapped_again.push_front(Track(4, &drops));
    let round_tripped = BrandedVecDeque::from(wrapped_again).into_vec_deque();
    let ids: alloc::vec::Vec<u32> = round_tripped.iter().map(|item| item.0).collect();
    assert_eq!(ids, [4, 5, 6, 7, 8, 9, 10]);
    assert_eq!(drops.get(), 5);
    drop(round_tripped);
    assert_eq!(drops.get(), 12);
}

#[test]
fn make_contiguous_and_shrink_to_normalize_wrapped_deque() {
    use alloc::borrow::Cow;

    brand_scope(|token| {
        let mut deque = BrandedVecDeque::with_capacity(8);
        for i in 0..6_usize {
            deque.push_back(i);
        }
        for _ in 0..3 {
            deque.pop_front();
        }
        for i in 6..9_usize {
            deque.push_back(i);
        }
        let (_, back_before) = deque.as_slices(&token);
        assert!(!back_before.is_empty());

        let contiguous = deque.make_contiguous();
        assert_eq!(contiguous, &[3, 4, 5, 6, 7, 8]);
        contiguous[0] = 30;

        let cow = deque.borrow_cow(&token);
        assert!(matches!(cow, Cow::Borrowed(_)));
        assert_eq!(&*cow, &[30, 4, 5, 6, 7, 8]);

        deque.reserve(32);
        let expanded = deque.capacity();
        deque.shrink_to(8);
        assert!(deque.capacity() >= 8 && deque.capacity() <= expanded);
    });
}

#[test]
fn branded_deque_drain_supports_fold_rfold_and_fused() {
    use core::iter::FusedIterator;

    fn assert_fused<I: FusedIterator>(_: &I) {}

    brand_scope(|token| {
        let mut deque = (1_i32..=6).collect::<BrandedVecDeque<_>>();
        let mut drain = deque.drain(1..5);
        assert_fused(&drain);
        assert_eq!(drain.len(), 4);
        assert_eq!(drain.next(), Some(2));
        assert_eq!(drain.next_back(), Some(5));
        assert_eq!(drain.len(), 2);
        let folded = drain.fold(0, |acc, v| acc * 10 + v);
        assert_eq!(folded, 34);
        let (s1, s2) = deque.as_slices(&token);
        assert_eq!(s1, &[1, 6]);
        assert_eq!(s2, &[]);

        let mut deque = (1_i32..=4).collect::<BrandedVecDeque<_>>();
        let rfolded = deque.drain(..).rfold(0, |acc, v| acc * 10 + v);
        assert_eq!(rfolded, 4321);

        let mut empty_drain = deque.drain(..);
        assert_eq!(empty_drain.next(), None);
        assert_eq!(empty_drain.next(), None);
    });
}

#[test]
fn from_elem_from_vec_into_vec_and_get_mut_slices() {
    brand_scope(|token| {
        let zeros = BrandedVecDeque::from_elem(0_u32, 5);
        let (z1, z2) = zeros.as_slices(&token);
        assert_eq!(z1, &[0, 0, 0, 0, 0]);
        assert_eq!(z2, &[]);

        let raw = alloc::vec![10_u32, 20, 30, 40];
        let raw_ptr = raw.as_ptr();
        let deque = BrandedVecDeque::from(raw);
        assert_eq!(deque.as_slices(&token).0.as_ptr(), raw_ptr);
        let back = deque.into_vec();
        assert_eq!(back.as_ptr(), raw_ptr);
        assert_eq!(back, [10, 20, 30, 40]);

        let mut wrapped = BrandedVecDeque::with_capacity(8);
        wrapped.extend(0_usize..8);
        for _ in 0..5 {
            wrapped.pop_front();
        }
        wrapped.extend(8_usize..11);
        let (s1, s2) = wrapped.get_mut_slices();
        assert!(!s2.is_empty());
        s1[0] = 50;
        s2[0] = 80;
        let (r1, r2) = wrapped.as_slices(&token);
        assert_eq!(r1, &[50, 6, 7]);
        assert_eq!(r2, &[80, 9, 10]);
    });
}

#[cfg(feature = "std")]
#[test]
fn branded_deque_static_executor_inline_and_heap_shards() {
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
        // Contiguous fast path
        let mut contig = BrandedVecDeque::from_elem(0_usize, 8);
        contig.partition_for_each_mut_on::<InlineExec, _>(FixedParts::<2>, |start, shard| {
            for (offset, slot) in shard.iter_mut().enumerate() {
                *slot = start + offset;
            }
        });
        assert_eq!(CALLS.load(Ordering::Relaxed), 2);
        let sums =
            contig.partition_map_on::<InlineExec, _, _, _>(&token, FixedParts::<2>, |_, s| {
                s.iter().sum::<usize>()
            });
        assert_eq!(sums, [6, 22]);

        // Wrapped inline path (<= 32 physical shards)
        CALLS.store(0, Ordering::Relaxed);
        let mut wrapped = wrapped_three_three_queue();
        let lens = wrapped.partition_map_mut_on::<InlineExec, _, _>(FixedParts::<2>, |start, s| {
            for (offset, slot) in s.iter_mut().enumerate() {
                *slot = start + offset;
            }
            s.len()
        });
        assert_eq!(lens, [3, 3]);
        assert_eq!(CALLS.load(Ordering::Relaxed), 2);

        let visited = AtomicUsize::new(0);
        wrapped.partition_for_each_on::<InlineExec, _, _>(&token, FixedParts::<2>, |_, s| {
            visited.fetch_add(s.iter().sum::<usize>(), Ordering::Relaxed);
        });
        assert_eq!(visited.load(Ordering::Relaxed), 15);

        // Wrapped heap path (> 32 physical shards: 40 elements with FixedChunk::<1>)
        CALLS.store(0, Ordering::Relaxed);
        let mut large_wrapped = BrandedVecDeque::with_capacity(48);
        large_wrapped.extend(0_usize..40);
        for _ in 0..20 {
            large_wrapped.pop_front();
        }
        large_wrapped.extend(40_usize..60);
        assert!(!large_wrapped.as_slices(&token).1.is_empty());

        large_wrapped.partition_for_each_mut_on::<InlineExec, _>(
            FixedChunk::<1>,
            |start, shard| {
                shard[0] = start;
            },
        );
        assert_eq!(CALLS.load(Ordering::Relaxed), 40);
        let total = large_wrapped
            .partition_map_on::<InlineExec, _, _, _>(&token, FixedChunk::<1>, |_, shard| shard[0])
            .into_iter()
            .sum::<usize>();
        assert_eq!(total, (0_usize..40).sum::<usize>());
    });
}

#[cfg(feature = "std")]
#[test]
fn wrapped_deque_partition_chunk_size_max_does_not_overflow() {
    use melinoe::sync::{FixedChunk, PartitionPlan};

    brand_scope(|token| {
        let mut deque = wrapped_three_three_queue();
        let (front, back) = deque.as_slices(&token);
        assert_eq!(front, &[5, 6, 7]);
        assert_eq!(back, &[8, 9, 10]);

        let shards = deque.partition_map_with(
            &token,
            PartitionPlan::chunk_size(usize::MAX),
            |start, slice| (start, slice.to_vec()),
        );
        assert_eq!(shards, vec![(0, vec![5, 6, 7]), (3, vec![8, 9, 10])]);

        deque.partition_for_each_mut_with(FixedChunk::<{ usize::MAX }>, |start, slice| {
            for (offset, slot) in slice.iter_mut().enumerate() {
                *slot = (start + offset) * 10;
            }
        });
        let updated =
            deque.partition_map_with(&token, FixedChunk::<{ usize::MAX }>, |start, slice| {
                (start, slice.to_vec())
            });
        assert_eq!(updated, vec![(0, vec![0, 10, 20]), (3, vec![30, 40, 50])]);
    });
}

#[test]
fn branded_vec_deque_drain_supports_nth_and_nth_back() {
    brand_scope(|token| {
        let mut deque = (0_i32..8).collect::<BrandedVecDeque<_>>();
        {
            let mut drain = deque.drain(1..7);
            assert_eq!(drain.nth(1), Some(2));
            assert_eq!(drain.nth_back(1), Some(5));
            assert_eq!(drain.len(), 2);
            assert_eq!(drain.next(), Some(3));
            assert_eq!(drain.nth(5), None);
        }
        let (front, back) = deque.as_slices(&token);
        assert_eq!(front, &[0, 7]);
        assert!(back.is_empty());
    });
}

#[cfg(feature = "std")]
#[test]
fn branded_vec_deque_drain_nth_back_drops_skipped_and_survives_drop_panic() {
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
        let mut deque = (0..6)
            .map(|id| TrackDrop {
                id,
                panic_on_drop: id == 3,
            })
            .collect::<BrandedVecDeque<_>>();

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut drain = deque.drain(1..5);
            // Skips ids 4 and 3 (panics while dropping id 3 inside `nth_back`).
            let _ = drain.nth_back(2);
        }))
        .is_err();
        assert!(panicked);
        // Drain drop glue cleans up remaining drained elements (ids 1..5 = 4 drops).
        assert_eq!(DROPS.load(Ordering::Relaxed), 4);
        let (front, back) = deque.as_slices(&token);
        let remaining: Vec<usize> = front.iter().chain(back.iter()).map(|v| v.id).collect();
        assert_eq!(remaining, vec![0, 5]);
    });
    assert_eq!(DROPS.load(Ordering::Relaxed), 6);
}
