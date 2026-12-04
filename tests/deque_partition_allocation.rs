//! Allocation contract for the public single-shard deque path.
#![cfg(feature = "std")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use melinoe::{brand_scope, sync::PartitionPlan, BrandedVecDeque};
use tracing::info_span;
use tracing_subscriber::fmt::format::FmtSpan;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

// SAFETY: pointers, layouts, and allocator operations are forwarded to System.
// The per-thread counter observes allocation calls without allocating.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|calls| calls.set(calls.get().map(|count| count + 1)));
        // SAFETY: GlobalAlloc's caller supplies the System allocation layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the pointer and layout came from System through this allocator.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn a_single_deque_shard_needs_no_descriptor_storage() {
    let subscriber = tracing_subscriber::fmt()
        .with_test_writer()
        .with_span_events(FmtSpan::FULL)
        .finish();
    let _subscriber = tracing::subscriber::set_default(subscriber);

    brand_scope(|token| {
        let (mut queue, plan) = info_span!("arrange").in_scope(|| {
            let queue: BrandedVecDeque<_> = [7, 11, 19].into_iter().collect();
            (queue, PartitionPlan::parts(1))
        });
        let (read, write, sum) = info_span!("act").in_scope(|| {
            let sum = std::sync::atomic::AtomicUsize::new(0);
            ALLOCATIONS.with(|calls| calls.set(Some(0)));
            queue.partition_for_each_with(&token, plan, |start, shard| {
                assert_eq!(start, 0);
                sum.store(shard.iter().sum(), std::sync::atomic::Ordering::Relaxed);
            });
            let read = ALLOCATIONS.with(|calls| calls.replace(Some(0)));
            queue.partition_for_each_mut_with(plan, |start, shard| {
                assert_eq!(start, 0);
                shard[1] += shard[0];
            });
            let write = ALLOCATIONS.with(|calls| calls.replace(None));
            (read, write, sum.into_inner())
        });
        info_span!("assert").in_scope(|| {
            assert_eq!(sum, 37);
            let (front, back) = queue.as_slices(&token);
            assert_eq!(front, &[7, 18, 19]);
            assert!(back.is_empty());
            assert_eq!((read, write), (Some(0), Some(0)));
        });
    });
}
