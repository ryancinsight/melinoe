//! Value-semantic tests for the `thread_cached!` per-thread cache macro.
#![cfg_attr(nightly_tls_active, feature(thread_local))]

melinoe::thread_cached! {
    /// Per-thread test cache.
    pub mod cached_value: u64;
}

#[test]
fn first_access_initializes_and_later_accesses_reuse() {
    let value = cached_value::get_or_init(|| 41);
    assert_eq!(value, 41);
    // Init closure must not run again on the same thread.
    assert_eq!(cached_value::get_or_init(|| panic!("re-init")), 41);
}

#[test]
fn set_overwrites_for_the_calling_thread() {
    cached_value::set(7);
    assert_eq!(cached_value::get_or_init(|| panic!("re-init")), 7);
    cached_value::set(9);
    assert_eq!(cached_value::get_or_init(|| panic!("re-init")), 9);
}

#[test]
fn threads_have_independent_caches() {
    cached_value::set(100);
    let other = std::thread::spawn(|| {
        // Fresh thread: uninitialized, runs its own init.
        let initial = cached_value::get_or_init(|| 200);
        cached_value::set(201);
        (initial, cached_value::get_or_init(|| panic!("re-init")))
    })
    .join()
    .expect("invariant: spawned test thread completes");
    assert_eq!(other, (200, 201));
    // Spawned thread's writes never leak into this thread's slot.
    assert_eq!(cached_value::get_or_init(|| panic!("re-init")), 100);
}

#[test]
fn get_and_clear_inspect_and_invalidate_cache() {
    cached_value::clear();
    assert_eq!(cached_value::get(), None);

    let val = cached_value::get_or_init(|| 42);
    assert_eq!(val, 42);
    assert_eq!(cached_value::get(), Some(42));

    cached_value::clear();
    assert_eq!(cached_value::get(), None);

    cached_value::set(13);
    assert_eq!(cached_value::get(), Some(13));

    cached_value::clear();
    assert_eq!(cached_value::get(), None);
}

melinoe::thread_cached! {
    /// Per-thread const-initialized test counter.
    pub mod initialized_value: usize = 5;
}

#[test]
fn const_initialized_supports_get_set_replace_update_reset() {
    initialized_value::reset();
    assert_eq!(initialized_value::get(), 5);

    initialized_value::set(12);
    assert_eq!(initialized_value::get(), 12);

    assert_eq!(initialized_value::replace(20), 12);
    assert_eq!(initialized_value::get(), 20);

    assert_eq!(initialized_value::update(|v| v + 7), 20);
    assert_eq!(initialized_value::get(), 27);

    let mut calls = 0_usize;
    let next = initialized_value::update_and_get(|v| {
        calls += 1;
        v * 2 + 1
    });
    assert_eq!(calls, 1);
    assert_eq!(next, 55);
    assert_eq!(initialized_value::get(), 55);

    initialized_value::reset();
    assert_eq!(initialized_value::get(), 5);
}

#[test]
fn const_initialized_update_and_get_is_isolated_per_thread() {
    initialized_value::set(100);
    let other = std::thread::spawn(|| {
        let first = initialized_value::update_and_get(|v| v + 10);
        let second = initialized_value::update_and_get(|v| v * 3);
        (first, second, initialized_value::get())
    })
    .join()
    .expect("invariant: spawned test thread completes");
    assert_eq!(other, (15, 45, 45));
    assert_eq!(initialized_value::get(), 100);
}

#[test]
fn const_initialized_is_isolated_per_thread() {
    initialized_value::set(100);
    let other = std::thread::spawn(|| {
        let start = initialized_value::get();
        let prev = initialized_value::update(|v| v + 10);
        let after = initialized_value::get();
        (start, prev, after)
    })
    .join()
    .expect("invariant: spawned test thread completes");
    assert_eq!(other, (5, 5, 15));
    assert_eq!(initialized_value::get(), 100);
}

#[test]
fn const_initialized_with_cell_supports_conditional_updates_and_isolation() {
    initialized_value::set(10);

    let unchanged = initialized_value::with_cell(|cell| {
        let current = cell.get();
        if current > 20 {
            cell.set(current + 1);
            true
        } else {
            false
        }
    });
    assert!(!unchanged);
    assert_eq!(initialized_value::get(), 10);

    let updated = initialized_value::with_cell(|cell| {
        let current = cell.get();
        cell.set(current * 3);
        cell.get()
    });
    assert_eq!(updated, 30);
    assert_eq!(initialized_value::get(), 30);

    let other = std::thread::spawn(|| {
        initialized_value::with_cell(|cell| {
            let start = cell.get();
            cell.set(start + 7);
            (start, cell.get())
        })
    })
    .join()
    .expect("invariant: spawned test thread completes");
    assert_eq!(other, (5, 12));
    assert_eq!(initialized_value::get(), 30);
}
