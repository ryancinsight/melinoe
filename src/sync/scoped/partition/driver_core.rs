//! The single generic engine behind every partition driver.
//!
//! Both the mutable-shard ([`super::map`]) and shared-slice ([`super::read_map`])
//! drivers reduce to the same shape: *run `num_chunks` independent tasks, each
//! producing an `R`, and collect the results in index order, propagating the
//! first panic*. The only thing that varies between them is how task `index`
//! turns into an `R` — the mutable path builds a
//! [`WriterShard`](crate::region::WriterShard) from a disjoint sub-slice and
//! calls the user closure; the shared path builds a `&[T]`. That variation is
//! captured entirely by the `run: Fn(usize) -> R` closure each driver supplies,
//! so the delicate machinery — the `MaybeUninit` out-buffer, the
//! [`ExecutorDropGuard`] unwind handling, the panic mutex, and the
//! `Vec::from_raw_parts` teardown — lives here exactly once.

use std::vec::Vec;

use super::executor::registered_parallel_executor;

type PanicPayload = Option<std::boxed::Box<dyn std::any::Any + Send>>;

type PanicPayloadMutex = std::sync::Mutex<PanicPayload>;

fn lock_panic_payload(mutex: &PanicPayloadMutex) -> std::sync::MutexGuard<'_, PanicPayload> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn take_panic_payload(mutex: PanicPayloadMutex) -> PanicPayload {
    mutex
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Guards the raw `MaybeUninit` out-buffer while the registered executor runs.
///
/// If a task panics and unwinds *through* the executor call (rather than being
/// caught by the per-task `catch_unwind`), this guard runs on unwind and (a)
/// drops exactly the slots the tasks marked initialized and (b) frees the
/// backing allocation, so no leak or double-drop occurs. On the normal path the
/// driver sets `active = false` after the executor returns and takes ownership of
/// the buffer itself.
/// Stack-inline completion-flag capacity for `Drop` results.
///
/// Up to 64 chunks fit in a single 64-byte cache line on the stack with plain
/// disjoint `bool` stores — avoiding both the heap allocation of `Vec<bool>`
/// and the atomic RMW overhead of a shared bitmask word.
const INLINE_FLAG_CAP: usize = 64;

struct ExecutorDropGuard<R> {
    out_ptr: *mut core::mem::MaybeUninit<R>,
    capacity: usize,
    successful_ptr: *const bool,
    num_chunks: usize,
    active: bool,
}

impl<R> Drop for ExecutorDropGuard<R> {
    fn drop(&mut self) {
        if self.active {
            if core::mem::needs_drop::<R>() {
                for index in 0..self.num_chunks {
                    // SAFETY: `successful_ptr` points at a live `[bool; num_chunks]`
                    // prefix (either the stack-local `inline_flags` buffer or the
                    // driver's `successful` vec, both declared before this guard),
                    // and `out_ptr` at a `MaybeUninit<R>` allocation of
                    // `capacity >= num_chunks`. A `true` flag was set only after
                    // the matching slot was `write`-initialized with a valid `R`,
                    // and the executor contract guarantees all workers have
                    // completed/joined before drop runs, so dropping initialized
                    // slots in place is sound and happens at most once.
                    unsafe {
                        if *self.successful_ptr.add(index) {
                            self.out_ptr.add(index).cast::<R>().drop_in_place();
                        }
                    }
                }
            }
            // SAFETY: `out_ptr`/`capacity` are the pointer and capacity of the
            // `Vec<MaybeUninit<R>>` the driver `forget`-leaked; reconstructing it
            // with length `0` frees the backing allocation without dropping any
            // element (initialized ones were dropped above).
            unsafe {
                let _ = Vec::from_raw_parts(self.out_ptr, 0, self.capacity);
            }
        }
    }
}

/// Context handed to the raw task wrapper through the executor's `*mut ()`.
///
/// Holds only shared/read-only state plus the per-slot output pointers; each
/// task writes solely to its own `index` slot and flag, so no field is a shared
/// mutable aliasing hazard.
struct TaskContext<'a, R, Run> {
    run: &'a Run,
    out_ptr: *mut core::mem::MaybeUninit<R>,
    successful_ptr: *mut bool,
    panic_payload: &'a PanicPayloadMutex,
}

/// The raw per-task entry point handed to a registered executor.
///
/// # Safety
///
/// `data` must be a live `*mut TaskContext<'_, R, Run>` valid for the whole
/// executor call, and the executor must invoke each `index` in
/// `0..num_chunks` at most once (the [`ParallelExecutor`](super::ParallelExecutor)
/// contract), so no two invocations touch the same `out_ptr`/`successful_ptr`
/// slot.
unsafe fn task_wrapper<R, Run>(index: usize, data: *mut ())
where
    R: Send,
    Run: Fn(usize) -> R + Sync,
{
    // SAFETY: by the function contract `data` is a live `TaskContext<'_, R, Run>`
    // borrowed for the duration of the executor call; the fields read here
    // (`run`, `panic_payload`) are shared-immutable, and the per-slot writes
    // below target this task's unique `index`.
    let ctx = unsafe { &*(data as *const TaskContext<'_, R, Run>) };

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.run)(index)));

    match result {
        Ok(val) => {
            // SAFETY: `index` is unique to this task (executor contract), so this
            // is the sole writer of slot `index`; the slot is uninitialized
            // `MaybeUninit<R>` and is written exactly once, after which its flag
            // is set when `R` needs drop so teardown knows to drop it.
            unsafe {
                ctx.out_ptr
                    .add(index)
                    .write(core::mem::MaybeUninit::new(val));
                if core::mem::needs_drop::<R>() {
                    *ctx.successful_ptr.add(index) = true;
                }
            }
        }
        Err(payload) => {
            let mut g = lock_panic_payload(ctx.panic_payload);
            if g.is_none() {
                *g = Some(payload);
            }
        }
    }
}

/// Execute `num_chunks` tasks through an executor callback, collecting results
/// in index order and re-raising the first task panic.
///
/// # Safety
///
/// `exec` must uphold the [`ParallelExecutor`](super::ParallelExecutor)
/// contract: invoke `task(index, ctx)` for every `index` in `0..num_chunks`
/// exactly once and return only after the last invocation has completed (or
/// unwind through the caller).
unsafe fn drive_with_exec<R, Run, Exec>(num_chunks: usize, run: Run, exec: Exec) -> Vec<R>
where
    R: Send,
    Run: Fn(usize) -> R + Sync,
    Exec: FnOnce(usize, unsafe fn(usize, *mut ()), *mut ()),
{
    // Skip allocating/writing initialization tracking when `R` has no
    // destructor. For `Drop` types with at most `INLINE_FLAG_CAP` chunks (the
    // common case), track completion in an inline stack `[bool; INLINE_FLAG_CAP]`
    // prefix to avoid both a heap allocation and atomic RMW instructions; fall
    // back to `Vec<bool>` for larger chunk counts. Prepared before leaking `out`
    // so an allocation failure here cannot leak `out`.
    let mut inline_flags = core::mem::MaybeUninit::<[bool; INLINE_FLAG_CAP]>::uninit();
    let use_inline_flags = core::mem::needs_drop::<R>() && num_chunks <= INLINE_FLAG_CAP;
    let mut successful = if core::mem::needs_drop::<R>() && !use_inline_flags {
        std::vec![false; num_chunks]
    } else {
        Vec::new()
    };
    let successful_ptr = if use_inline_flags {
        let base = inline_flags.as_mut_ptr().cast::<bool>();
        // SAFETY: `use_inline_flags` ensures `num_chunks <= INLINE_FLAG_CAP`,
        // so zeroing `num_chunks` bytes is in-bounds of `inline_flags` and
        // initializes the active prefix to `false` (`0u8`).
        unsafe {
            core::ptr::write_bytes(base, 0, num_chunks);
        }
        base
    } else {
        successful.as_mut_ptr()
    };

    let mut out: Vec<core::mem::MaybeUninit<R>> = Vec::with_capacity(num_chunks);
    let out_ptr = out.as_mut_ptr();
    let capacity = out.capacity();
    core::mem::forget(out);
    let panic_payload = PanicPayloadMutex::new(None);

    // Declared after `inline_flags` and `successful` so LIFO drop order runs
    // the guard while both remain live.
    let mut guard = ExecutorDropGuard {
        out_ptr,
        capacity,
        successful_ptr,
        num_chunks,
        active: true,
    };

    let mut ctx = TaskContext {
        run: &run,
        out_ptr,
        successful_ptr,
        panic_payload: &panic_payload,
    };

    exec(
        num_chunks,
        task_wrapper::<R, Run>,
        core::ptr::addr_of_mut!(ctx).cast::<()>(),
    );

    // If a task panicked, leave `guard.active = true` so unwinding drops
    // initialized slots (when `needs_drop::<R>()`) and frees `out_ptr`.
    if let Some(payload) = take_panic_payload(panic_payload) {
        std::panic::resume_unwind(payload);
    }

    // The executor returned without panic: take manual ownership back.
    guard.active = false;

    // SAFETY: on the panic-free path every one of the `num_chunks` slots was
    // written exactly once (executor ran each index), so the buffer is a
    // fully-initialized `[R; num_chunks]`; `MaybeUninit<R>` shares `R`'s
    // layout, and `capacity` is the original allocation capacity, so this
    // reconstitutes the owning `Vec<R>` without copy.
    unsafe { Vec::from_raw_parts(out_ptr.cast::<R>(), num_chunks, capacity) }
}

/// Run `num_chunks` tasks directly on a statically known [`ParallelExecutor`],
/// avoiding the global `AtomicPtr` load and indirect shim call.
pub(crate) fn drive_on<E, R, Run>(num_chunks: usize, run: Run) -> Vec<R>
where
    E: super::ParallelExecutor,
    R: Send,
    Run: Fn(usize) -> R + Sync,
{
    debug_assert!(num_chunks >= 1, "drive_on requires at least one chunk");

    if num_chunks == 1 {
        return std::vec![run(0)];
    }

    // SAFETY: `E` implements `unsafe trait ParallelExecutor`, so
    // `E::run_indexed` upholds the exact-once, blocking completion contract
    // required by `drive_with_exec`.
    unsafe {
        drive_with_exec(num_chunks, run, |n, task, ctx| {
            E::run_indexed(n, task, ctx);
        })
    }
}

/// Run `num_chunks` tasks that each turn an index into an `R`, collecting the
/// results in index order and re-raising the first task panic.
///
/// `num_chunks` must be `>= 1` (callers return early for the empty region).
/// `run(index)` is invoked once per `index` in `0..num_chunks`; the closure owns
/// whatever per-index shard construction the driver needs. When a parallel
/// executor is registered it drives the tasks; otherwise the work runs on scoped
/// OS threads (one task inline on the current thread).
///
/// # Panics
///
/// Re-raises (via [`resume_unwind`](std::panic::resume_unwind)) the first panic
/// observed from any `run` invocation, after dropping every successfully
/// produced result so nothing leaks.
pub(crate) fn drive<R, Run>(num_chunks: usize, run: Run) -> Vec<R>
where
    R: Send,
    Run: Fn(usize) -> R + Sync,
{
    debug_assert!(num_chunks >= 1, "drive requires at least one chunk");

    if num_chunks == 1 {
        return std::vec![run(0)];
    }

    if let Some(executor) = registered_parallel_executor() {
        // SAFETY: `executor` wraps a registered `ParallelExecutor` shim that
        // upholds the exact-once, blocking completion contract required by
        // `drive_with_exec`.
        return unsafe {
            drive_with_exec(num_chunks, run, |n, task, ctx| {
                executor.execute(n, task, ctx);
            })
        };
    }

    // Specialize the common 2-shard fallback so we do not allocate a
    // single-element `Vec<JoinHandle<_>>` on the heap.
    if num_chunks == 2 {
        return std::thread::scope(|scope| {
            let run = &run;
            let handle = scope.spawn(move || run(0));
            let last = run(1);
            let first = match handle.join() {
                Ok(value) => value,
                Err(payload) => std::panic::resume_unwind(payload),
            };
            std::vec![first, last]
        });
    }

    std::thread::scope(|scope| {
        let run = &run;
        let mut handles = Vec::with_capacity(num_chunks - 1);
        for index in 0..(num_chunks - 1) {
            handles.push(scope.spawn(move || run(index)));
        }

        let last = run(num_chunks - 1);

        let mut results = Vec::with_capacity(num_chunks);
        for h in handles {
            match h.join() {
                Ok(value) => results.push(value),
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
        results.push(last);
        results
    })
}

/// Context handed to the raw task wrapper for zero-result (`for_each`) tasks.
///
/// Omits output and initialization-flag pointers altogether, keeping the context
/// to two words.
struct ForEachContext<'a, Run> {
    run: &'a Run,
    panic_payload: &'a PanicPayloadMutex,
}

/// Raw per-task entry point for zero-result (`for_each`) tasks.
///
/// # Safety
///
/// `data` must be a live `*mut ForEachContext<'_, Run>` valid for the whole
/// executor call.
unsafe fn for_each_wrapper<Run>(index: usize, data: *mut ())
where
    Run: Fn(usize) + Sync,
{
    // SAFETY: by the function contract `data` is a live `ForEachContext<'_, Run>`
    // borrowed for the duration of the executor call; both fields are
    // shared-immutable references.
    let ctx = unsafe { &*(data as *const ForEachContext<'_, Run>) };

    if let Err(payload) =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.run)(index)))
    {
        let mut g = lock_panic_payload(ctx.panic_payload);
        if g.is_none() {
            *g = Some(payload);
        }
    }
}

/// Execute `num_chunks` zero-result tasks through an executor callback and
/// re-raise the first task panic without allocating a result or bitmap buffer.
///
/// # Safety
///
/// `exec` must uphold the [`ParallelExecutor`](super::ParallelExecutor)
/// contract: invoke `task(index, ctx)` for every `index` in `0..num_chunks`
/// exactly once and return only after the last invocation has completed (or
/// unwind through the caller).
unsafe fn drive_for_each_with_exec<Run, Exec>(num_chunks: usize, run: Run, exec: Exec)
where
    Run: Fn(usize) + Sync,
    Exec: FnOnce(usize, unsafe fn(usize, *mut ()), *mut ()),
{
    let panic_payload = PanicPayloadMutex::new(None);
    let mut ctx = ForEachContext {
        run: &run,
        panic_payload: &panic_payload,
    };

    exec(
        num_chunks,
        for_each_wrapper::<Run>,
        core::ptr::addr_of_mut!(ctx).cast::<()>(),
    );

    if let Some(payload) = take_panic_payload(panic_payload) {
        std::panic::resume_unwind(payload);
    }
}

/// Run `num_chunks` zero-result tasks directly on a statically known
/// [`ParallelExecutor`], avoiding both the global `AtomicPtr` load and any
/// result/bitmap allocation.
pub(crate) fn drive_for_each_on<E, Run>(num_chunks: usize, run: Run)
where
    E: super::ParallelExecutor,
    Run: Fn(usize) + Sync,
{
    debug_assert!(
        num_chunks >= 1,
        "drive_for_each_on requires at least one chunk"
    );

    if num_chunks == 1 {
        run(0);
        return;
    }

    // SAFETY: `E` implements `unsafe trait ParallelExecutor`, so
    // `E::run_indexed` upholds the exact-once, blocking completion contract
    // required by `drive_for_each_with_exec`.
    unsafe {
        drive_for_each_with_exec(num_chunks, run, |n, task, ctx| {
            E::run_indexed(n, task, ctx);
        });
    }
}

/// Run `num_chunks` zero-result tasks, re-raising the first task panic without
/// allocating a result buffer or initialization bitmap.
pub(crate) fn drive_for_each<Run>(num_chunks: usize, run: Run)
where
    Run: Fn(usize) + Sync,
{
    debug_assert!(
        num_chunks >= 1,
        "drive_for_each requires at least one chunk"
    );

    if num_chunks == 1 {
        run(0);
        return;
    }

    if let Some(executor) = registered_parallel_executor() {
        // SAFETY: `executor` wraps a registered `ParallelExecutor` shim that
        // upholds the exact-once, blocking completion contract required by
        // `drive_for_each_with_exec`.
        unsafe {
            drive_for_each_with_exec(num_chunks, run, |n, task, ctx| {
                executor.execute(n, task, ctx);
            });
        }
        return;
    }

    // Specialize the common 2-shard fallback for zero heap allocation.
    if num_chunks == 2 {
        std::thread::scope(|scope| {
            let run = &run;
            let handle = scope.spawn(move || run(0));
            run(1);
            if let Err(payload) = handle.join() {
                std::panic::resume_unwind(payload);
            }
        });
        return;
    }

    std::thread::scope(|scope| {
        let run = &run;
        let mut handles = Vec::with_capacity(num_chunks - 1);
        for index in 0..(num_chunks - 1) {
            handles.push(scope.spawn(move || run(index)));
        }

        run(num_chunks - 1);

        let mut first_panic = None;
        for h in handles {
            if let Err(payload) = h.join() {
                if first_panic.is_none() {
                    first_panic = Some(payload);
                }
            }
        }
        if let Some(payload) = first_panic {
            std::panic::resume_unwind(payload);
        }
    });
}

#[cfg(test)]
// Test code is exempt from `clippy::unwrap_used`: a panic here is the
// assertion, not a defect escaping into a consumer's process.
#[allow(clippy::unwrap_used)]
mod tests {
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::boxed::Box;
    use std::vec::Vec;

    use super::{
        drive_with_exec, for_each_wrapper, lock_panic_payload, take_panic_payload, ForEachContext,
        PanicPayloadMutex, TaskContext,
    };

    #[test]
    fn for_each_wrapper_preserves_first_panic_across_poisoning() {
        let mutex = PanicPayloadMutex::new(None);
        let poison = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut payload = mutex.lock().unwrap();
            *payload = Some(Box::new("first for_each panic"));
            panic!("poison for_each mutex");
        }));
        assert!(poison.is_err());

        let run: fn(usize) = |_| panic!("second for_each panic");
        let mut context = ForEachContext {
            run: &run,
            panic_payload: &mutex,
        };

        unsafe {
            for_each_wrapper::<fn(usize)>(0, core::ptr::addr_of_mut!(context).cast::<()>());
        }

        let payload = take_panic_payload(mutex).expect("first panic payload survives poisoning");
        assert_eq!(
            payload.downcast_ref::<&'static str>(),
            Some(&"first for_each panic")
        );
    }

    #[test]
    fn poisoned_payload_mutex_preserves_the_first_panic() {
        let mutex = PanicPayloadMutex::new(None);
        let poison = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut payload = mutex.lock().unwrap();
            *payload = Some(Box::new("first panic"));
            panic!("poison payload mutex");
        }));
        let Err(poison_payload) = poison else {
            panic!("poisoning the payload mutex must unwind");
        };
        assert_eq!(
            poison_payload.downcast_ref::<&'static str>(),
            Some(&"poison payload mutex")
        );

        let run: fn(usize) = |_| panic!("second panic");
        let mut successful = false;
        let mut context = TaskContext::<(), fn(usize)> {
            run: &run,
            out_ptr: core::ptr::null_mut(),
            successful_ptr: &mut successful,
            panic_payload: &mutex,
        };

        // The task wrapper's recovery path must not mask the first payload or
        // panic again merely because another task reports a panic afterward.
        unsafe {
            super::task_wrapper::<(), fn(usize)>(0, core::ptr::addr_of_mut!(context).cast::<()>());
        }

        let payload = take_panic_payload(mutex).expect("first panic payload survives poisoning");
        assert_eq!(payload.downcast_ref::<&'static str>(), Some(&"first panic"));

        // Keep the lock helper exercised directly as well: poisoned state is a
        // recoverable condition for this payload-only mutex.
        let mutex = PanicPayloadMutex::new(None);
        let poison = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = mutex.lock().unwrap();
            panic!("poison empty payload mutex");
        }));
        let Err(poison_payload) = poison else {
            panic!("poisoning the empty payload mutex must unwind");
        };
        assert_eq!(
            poison_payload.downcast_ref::<&'static str>(),
            Some(&"poison empty payload mutex")
        );
        let payload = lock_panic_payload(&mutex);
        assert_eq!(payload.as_ref().map(|_| ()), None);
    }

    struct DropTracker<'a> {
        drops: &'a AtomicUsize,
        id: usize,
    }

    impl Drop for DropTracker<'_> {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::Relaxed);
            let _ = self.id;
        }
    }

    struct DropZst<'a>(&'a AtomicUsize);

    impl Drop for DropZst<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn run_sequential(num_chunks: usize, task: unsafe fn(usize, *mut ()), ctx: *mut ()) {
        for index in 0..num_chunks {
            unsafe { task(index, ctx) };
        }
    }

    #[test]
    fn drive_with_exec_drops_exact_initialized_slots_inline_and_heap() {
        let cap = super::INLINE_FLAG_CAP;
        for num_chunks in [1, 2, cap - 1, cap, cap + 1, cap + 5] {
            let drops = AtomicUsize::new(0);
            let panic_at = num_chunks / 2;

            // Panic path: every slot except `panic_at` is initialized and dropped once.
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                drive_with_exec(
                    num_chunks,
                    |index| {
                        assert!(index != panic_at, "boom at {index}");
                        DropTracker {
                            drops: &drops,
                            id: index,
                        }
                    },
                    run_sequential,
                )
            }));
            assert!(res.is_err(), "expected panic for num_chunks={num_chunks}");
            assert_eq!(
                drops.load(Ordering::Relaxed),
                num_chunks - 1,
                "wrong drop count on panic for num_chunks={num_chunks}"
            );

            // Happy path: returned Vec holds all values and drops them once on scope exit.
            drops.store(0, Ordering::Relaxed);
            let out: Vec<DropTracker<'_>> = unsafe {
                drive_with_exec(
                    num_chunks,
                    |index| DropTracker {
                        drops: &drops,
                        id: index,
                    },
                    run_sequential,
                )
            };
            assert_eq!(out.len(), num_chunks);
            for (i, item) in out.iter().enumerate() {
                assert_eq!(item.id, i);
            }
            assert_eq!(drops.load(Ordering::Relaxed), 0);
            drop(out);
            assert_eq!(drops.load(Ordering::Relaxed), num_chunks);
        }
    }

    #[test]
    fn drive_with_exec_handles_drop_zst_inline_and_heap() {
        let cap = super::INLINE_FLAG_CAP;
        for num_chunks in [cap, cap + 1] {
            let drops = AtomicUsize::new(0);
            let panic_at = num_chunks - 1;
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                drive_with_exec(
                    num_chunks,
                    |index| {
                        assert!(index != panic_at, "zst boom");
                        DropZst(&drops)
                    },
                    run_sequential,
                )
            }));
            assert!(res.is_err());
            assert_eq!(drops.load(Ordering::Relaxed), num_chunks - 1);
        }
    }

    fn run_scoped_parallel(num_chunks: usize, task: unsafe fn(usize, *mut ()), ctx: *mut ()) {
        #[derive(Clone, Copy)]
        struct SendPtr(*mut ());
        // SAFETY: `drive_with_exec` passes a `TaskContext` whose fields are
        // safe to share across scoped worker threads for disjoint indices.
        unsafe impl Send for SendPtr {}
        unsafe impl Sync for SendPtr {}

        let ctx = SendPtr(ctx);
        let workers = num_chunks.min(8);
        std::thread::scope(|scope| {
            let per_worker = num_chunks.div_ceil(workers);
            for w in 0..workers {
                let lo = w * per_worker;
                let hi = (lo + per_worker).min(num_chunks);
                scope.spawn(move || {
                    for index in lo..hi {
                        let ptr = ctx;
                        unsafe { task(index, ptr.0) };
                    }
                });
            }
        });
    }

    #[test]
    fn drive_with_exec_multithreaded_drops_exact_slots_on_panic() {
        let cap = super::INLINE_FLAG_CAP;
        for num_chunks in [8, cap, cap + 1] {
            let drops = AtomicUsize::new(0);
            let panic_a = num_chunks / 3;
            let panic_b = (2 * num_chunks) / 3;
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                drive_with_exec(
                    num_chunks,
                    |index| {
                        assert!(index != panic_a && index != panic_b, "mt boom at {index}");
                        DropTracker {
                            drops: &drops,
                            id: index,
                        }
                    },
                    run_scoped_parallel,
                )
            }));
            assert!(res.is_err(), "expected panic for num_chunks={num_chunks}");
            assert_eq!(
                drops.load(Ordering::Relaxed),
                num_chunks - 2,
                "wrong drop count on mt panic for num_chunks={num_chunks}"
            );
        }
    }

    #[test]
    fn scoped_two_shard_fast_path_preserves_order_and_panics() {
        // Test the scoped-thread fallback directly by calling `drive` /
        // `drive_for_each` only when no executor is registered. We also ensure
        // cleanup if anything panics.
        struct ClearGuard;
        impl Drop for ClearGuard {
            fn drop(&mut self) {
                super::super::clear_parallel_executor();
            }
        }
        super::super::clear_parallel_executor();
        let _clear = ClearGuard;

        // `drive(2)` happy path preserves `[run(0), run(1)]` order.
        let drops = AtomicUsize::new(0);
        let out: Vec<DropTracker<'_>> = super::drive(2, |index| DropTracker {
            drops: &drops,
            id: index + 10,
        });
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].id, 10);
        assert_eq!(out[1].id, 11);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        drop(out);
        assert_eq!(drops.load(Ordering::Relaxed), 2);

        // `drive(2)` worker panic drops inline result and propagates payload.
        drops.store(0, Ordering::Relaxed);
        let worker_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            super::drive(2, |index| {
                assert!(index != 0, "worker-0 boom");
                DropTracker {
                    drops: &drops,
                    id: index,
                }
            })
        }));
        let Err(worker_err) = worker_res else {
            panic!("worker panic must propagate");
        };
        assert_eq!(
            worker_err.downcast_ref::<&'static str>(),
            Some(&"worker-0 boom")
        );
        assert_eq!(drops.load(Ordering::Relaxed), 1);

        // `drive(2)` inline panic joins worker cleanly, drops worker result,
        // and propagates inline payload.
        drops.store(0, Ordering::Relaxed);
        let inline_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            super::drive(2, |index| {
                assert!(index != 1, "inline-1 boom");
                DropTracker {
                    drops: &drops,
                    id: index,
                }
            })
        }));
        let Err(inline_err) = inline_res else {
            panic!("inline panic must propagate");
        };
        assert_eq!(
            inline_err.downcast_ref::<&'static str>(),
            Some(&"inline-1 boom")
        );
        assert_eq!(drops.load(Ordering::Relaxed), 1);

        // `drive_for_each(2)` runs both indices and propagates worker panic.
        let seen = [AtomicUsize::new(0), AtomicUsize::new(0)];
        super::drive_for_each(2, |index| {
            seen[index].fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(seen[0].load(Ordering::Relaxed), 1);
        assert_eq!(seen[1].load(Ordering::Relaxed), 1);

        let fe_err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            super::drive_for_each(2, |index| {
                assert!(index != 0, "fe-worker-0 boom");
            });
        }))
        .expect_err("for_each worker panic must propagate");
        assert_eq!(
            fe_err.downcast_ref::<&'static str>(),
            Some(&"fe-worker-0 boom")
        );

        let fe_inline_done = AtomicUsize::new(0);
        let fe_inline_err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            super::drive_for_each(2, |index| {
                assert!(index != 1, "fe-inline-1 boom");
                fe_inline_done.fetch_add(1, Ordering::Relaxed);
            });
        }))
        .expect_err("for_each inline panic must propagate");
        assert_eq!(
            fe_inline_err.downcast_ref::<&'static str>(),
            Some(&"fe-inline-1 boom")
        );
        // `std::thread::scope` joins worker 0 before propagating inline panic.
        assert_eq!(fe_inline_done.load(Ordering::Relaxed), 1);

        // `drive(2)` handles `Drop` ZSTs cleanly.
        let zst_drops = AtomicUsize::new(0);
        let zst_out: Vec<DropZst<'_>> = super::drive(2, |_| DropZst(&zst_drops));
        assert_eq!(zst_out.len(), 2);
        assert_eq!(zst_drops.load(Ordering::Relaxed), 0);
        drop(zst_out);
        assert_eq!(zst_drops.load(Ordering::Relaxed), 2);
    }
}
