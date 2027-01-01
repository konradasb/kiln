//! Atomics of loom, whose orderings [`Mistake::RelaxedOrderings`] removes.

use std::sync::atomic::Ordering;

use crate::exploration::Mistake;

/// Returns the ordering of an access.
fn weakened(ordering: Ordering) -> Ordering {
    if Mistake::RelaxedOrderings.is_made() {
        Ordering::Relaxed
    } else {
        ordering
    }
}

/// Defines an atomic with the methods of the standard library.
macro_rules! atomic {
    ($name:ident, $value:ty, $($change:ident)*) => {
        #[doc = concat!("An `", stringify!($name), "` of loom.")]
        #[derive(Debug, Default)]
        pub struct $name(loom::sync::atomic::$name);

        impl $name {
            /// Returns an atomic with this value.
            #[must_use]
            #[track_caller]
            pub fn new(value: $value) -> Self {
                Self(loom::sync::atomic::$name::new(value))
            }

            /// Returns the value.
            #[track_caller]
            pub fn load(&self, ordering: Ordering) -> $value {
                self.0.load(weakened(ordering))
            }

            /// Replaces the value.
            #[track_caller]
            pub fn store(&self, value: $value, ordering: Ordering) {
                self.0.store(value, weakened(ordering));
            }

            /// Changes the value, and returns the previous one.
            #[track_caller]
            pub fn update(
                &self,
                set_order: Ordering,
                fetch_order: Ordering,
                next: impl Fn($value) -> $value,
            ) -> $value {
                let next = |value| Some(next(value));
                let (set_order, fetch_order) = (weakened(set_order), weakened(fetch_order));
                // The closure always returns a value, so this does not fail.
                self.0.fetch_update(set_order, fetch_order, next).unwrap()
            }

            $(
                /// Changes the value, and returns the previous one.
                #[track_caller]
                pub fn $change(&self, value: $value, ordering: Ordering) -> $value {
                    self.0.$change(value, weakened(ordering))
                }
            )*
        }
    };
}

atomic!(AtomicBool, bool, swap fetch_or);
atomic!(AtomicU64, u64, swap fetch_and fetch_or fetch_add fetch_sub);
atomic!(AtomicUsize, usize, swap fetch_or fetch_add fetch_sub);

/// An `AtomicBool` that threads both store and swap.
///
/// Loom permits a store between the two halves of a concurrent `swap`, which then hides the stored
/// value. C11 forbids this. A store is therefore a swap here. Use this type only if no thread
/// relies on a store that another thread has replaced, because a swap also keeps the order of that
/// one.
#[derive(Debug, Default)]
pub struct SwappedBool(AtomicBool);

impl SwappedBool {
    /// Returns an atomic with this value.
    #[must_use]
    #[track_caller]
    pub fn new(value: bool) -> Self {
        Self(AtomicBool::new(value))
    }

    /// Returns the value.
    #[must_use]
    #[track_caller]
    pub fn load(&self, ordering: Ordering) -> bool {
        self.0.load(ordering)
    }

    /// Replaces the value.
    #[track_caller]
    pub fn store(&self, value: bool, ordering: Ordering) {
        self.0.swap(value, ordering);
    }

    /// Replaces the value, and returns the previous one.
    #[must_use]
    #[track_caller]
    pub fn swap(&self, value: bool, ordering: Ordering) -> bool {
        self.0.swap(value, ordering)
    }
}
