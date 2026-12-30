//! Per-thread value caching, consolidated from the duplicated
//! nightly-`#[thread_local]` / stable-`thread_local!` patterns that themis
//! (`CACHED_NODE`) and mnemosyne (`CACHED_CPU_ID`) carried independently.
//!
//! Thread-local statics cannot be expressed as a generic type — the storage
//! must be declared per site with the toolchain-appropriate attribute — so the
//! single authoritative implementation is the
//! [`thread_cached!`](crate::thread_cached!) macro, which
//! expands to a module owning the cfg-paired storage plus a typed accessor
//! surface. Boilerplate generation is the sanctioned macro use here: the
//! variation (nightly fast path vs stable fallback) is a *declaration-site*
//! dimension that traits and generics cannot capture.
//!
//! The lazy form stores `Option<T>` so "uninitialized" is a real state rather
//! than a sentinel value carved out of `T`'s domain; the const-initialized form
//! stores `T` directly when a valid initial value is known at compile time.

/// Declares a per-thread cached value with either lazy `Option<T>` storage or
/// const-initialized `T` storage.
///
/// ## Lazy `Option<T>` form (`mod $name: $ty;`)
///
/// Expands to a module named `$name` containing thread-local `Cell<Option<T>>`
/// storage and four functions:
///
/// - `get_or_init(init: impl FnOnce() -> T) -> T` — returns the cached value,
///   computing and caching it on first access from the calling thread.
/// - `set(value: T)` — overwrites the calling thread's cached value.
/// - `get() -> Option<T>` — reads the calling thread's cached value without
///   initializing it.
/// - `clear()` — returns the calling thread's cache to the uninitialized state.
///
/// ## Const-initialized form (`mod $name: $ty = $init;`)
///
/// Expands to a module named `$name` containing thread-local `Cell<T>` storage
/// initialized to the const expression `$init` and seven functions:
///
/// - `get() -> T` — reads the calling thread's current value.
/// - `set(value: T)` — overwrites the calling thread's value.
/// - `replace(value: T) -> T` — replaces the calling thread's value and returns
///   the previous one.
/// - `update(f: impl FnOnce(T) -> T) -> T` — transforms the calling thread's
///   value in place and returns the previous one.
/// - `update_and_get(f: impl FnOnce(T) -> T) -> T` — transforms the calling
///   thread's value in place and returns the updated one.
/// - `with_cell(f: impl FnOnce(&Cell<T>) -> R) -> R` — visits the calling
///   thread's [`Cell`](::core::cell::Cell) directly inside a single TLS lookup.
/// - `reset()` — resets the calling thread's value back to `$init`.
///
/// `T` must be `Copy`.
///
/// # Consumer requirements
///
/// On nightly toolchains the expansion uses `#[thread_local] Cell<...>` statics,
/// so the consuming crate must carry:
///
/// - a build script emitting `cargo:rustc-check-cfg=cfg(nightly_tls_active)`
///   and `cargo:rustc-cfg=nightly_tls_active` when the compiler is nightly
///   (themis and mnemosyne-local already do), and
/// - `#![cfg_attr(nightly_tls_active, feature(thread_local))]` at crate root.
///
/// On stable the expansion falls back to `std::thread_local!` with the same
/// `Cell<...>` payload, so a stable consumer must link `std`.
///
/// # Example
///
/// ```
/// #![cfg_attr(nightly_tls_active, feature(thread_local))]
/// melinoe::thread_cached! {
///     /// Cached worker shard index for the calling thread.
///     pub mod cached_shard: u32;
/// }
///
/// assert_eq!(cached_shard::get_or_init(|| 7), 7);
/// cached_shard::set(11);
/// assert_eq!(cached_shard::get(), Some(11));
/// cached_shard::clear();
/// assert_eq!(cached_shard::get(), None);
/// assert_eq!(cached_shard::get_or_init(|| 13), 13);
///
/// melinoe::thread_cached! {
///     /// Per-thread round-robin ticket starting at zero.
///     pub mod round_robin_ticket: usize = 0;
/// }
///
/// assert_eq!(round_robin_ticket::get(), 0);
/// assert_eq!(round_robin_ticket::update(|n| n.wrapping_add(1)), 0);
/// assert_eq!(round_robin_ticket::replace(5), 1);
/// assert_eq!(round_robin_ticket::get(), 5);
/// round_robin_ticket::with_cell(|cell| {
///     if cell.get() < 10 {
///         cell.set(10);
///     }
/// });
/// assert_eq!(round_robin_ticket::get(), 10);
/// round_robin_ticket::reset();
/// assert_eq!(round_robin_ticket::get(), 0);
/// ```
#[macro_export]
macro_rules! thread_cached {
    ($(#[$meta:meta])* $vis:vis mod $name:ident: $ty:ty;) => {
        $(#[$meta])*
        #[allow(unexpected_cfgs)]
        $vis mod $name {
            #[allow(unused_imports)]
            use super::*;

            #[cfg(nightly_tls_active)]
            #[thread_local]
            static VALUE: ::core::cell::Cell<Option<$ty>> =
                ::core::cell::Cell::new(None);

            #[cfg(not(nightly_tls_active))]
            ::std::thread_local! {
                static VALUE: ::core::cell::Cell<Option<$ty>> =
                    const { ::core::cell::Cell::new(None) };
            }

            #[cfg(nightly_tls_active)]
            #[cold]
            #[inline(never)]
            fn init_slow<F: FnOnce() -> $ty>(init: F) -> $ty {
                let value = init();
                VALUE.set(Some(value));
                value
            }

            #[cfg(not(nightly_tls_active))]
            #[cold]
            #[inline(never)]
            fn init_slow<F: FnOnce() -> $ty>(
                cell: &::core::cell::Cell<Option<$ty>>,
                init: F,
            ) -> $ty {
                let value = init();
                cell.set(Some(value));
                value
            }

            /// Returns the cached value, initializing it with `init` on the
            /// calling thread's first access.
            #[inline(always)]
            pub fn get_or_init(init: impl FnOnce() -> $ty) -> $ty {
                #[cfg(nightly_tls_active)]
                {
                    if let Some(value) = VALUE.get() {
                        value
                    } else {
                        init_slow(init)
                    }
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| {
                    if let Some(value) = cell.get() {
                        value
                    } else {
                        init_slow(cell, init)
                    }
                })
            }

            /// Overwrites the cached value for the calling thread.
            #[inline(always)]
            pub fn set(value: $ty) {
                #[cfg(nightly_tls_active)]
                {
                    VALUE.set(Some(value));
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| cell.set(Some(value)));
            }

            /// Returns the cached value if initialized, otherwise returns `None`.
            #[inline(always)]
            pub fn get() -> Option<$ty> {
                #[cfg(nightly_tls_active)]
                {
                    VALUE.get()
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| cell.get())
            }

            /// Clears the cached value for the calling thread.
            #[inline(always)]
            pub fn clear() {
                #[cfg(nightly_tls_active)]
                {
                    VALUE.set(None);
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| cell.set(None));
            }
        }
    };

    ($(#[$meta:meta])* $vis:vis mod $name:ident: $ty:ty = $init:expr;) => {
        $(#[$meta])*
        #[allow(unexpected_cfgs)]
        $vis mod $name {
            #[allow(unused_imports)]
            use super::*;

            const INIT: $ty = $init;

            #[cfg(nightly_tls_active)]
            #[thread_local]
            static VALUE: ::core::cell::Cell<$ty> = ::core::cell::Cell::new(INIT);

            #[cfg(not(nightly_tls_active))]
            ::std::thread_local! {
                static VALUE: ::core::cell::Cell<$ty> =
                    const { ::core::cell::Cell::new(INIT) };
            }

            /// Returns the calling thread's current value.
            #[inline(always)]
            #[must_use]
            pub fn get() -> $ty {
                #[cfg(nightly_tls_active)]
                {
                    VALUE.get()
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| cell.get())
            }

            /// Overwrites the calling thread's value.
            #[inline(always)]
            pub fn set(value: $ty) {
                #[cfg(nightly_tls_active)]
                {
                    VALUE.set(value);
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| cell.set(value));
            }

            /// Replaces the calling thread's value and returns the previous one.
            #[inline(always)]
            #[must_use]
            pub fn replace(value: $ty) -> $ty {
                #[cfg(nightly_tls_active)]
                {
                    VALUE.replace(value)
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| cell.replace(value))
            }

            /// Updates the calling thread's value using `f` and returns the
            /// previous value.
            #[inline(always)]
            pub fn update(f: impl FnOnce($ty) -> $ty) -> $ty {
                #[cfg(nightly_tls_active)]
                {
                    let prev = VALUE.get();
                    VALUE.set(f(prev));
                    prev
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| {
                    let prev = cell.get();
                    cell.set(f(prev));
                    prev
                })
            }

            /// Updates the calling thread's value using `f` and returns the
            /// updated value.
            #[inline(always)]
            #[must_use]
            pub fn update_and_get(f: impl FnOnce($ty) -> $ty) -> $ty {
                #[cfg(nightly_tls_active)]
                {
                    let next = f(VALUE.get());
                    VALUE.set(next);
                    next
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(|cell| {
                    let next = f(cell.get());
                    cell.set(next);
                    next
                })
            }

            /// Visits the calling thread's [`Cell`](::core::cell::Cell) directly
            /// inside a single TLS lookup.
            #[inline(always)]
            pub fn with_cell<R>(f: impl FnOnce(&::core::cell::Cell<$ty>) -> R) -> R {
                #[cfg(nightly_tls_active)]
                {
                    f(&VALUE)
                }
                #[cfg(not(nightly_tls_active))]
                VALUE.with(f)
            }

            /// Resets the calling thread's value back to its initial value.
            #[inline(always)]
            pub fn reset() {
                set(INIT);
            }
        }
    };
}
