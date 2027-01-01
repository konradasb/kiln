//! The declarations of Kani that the proofs use, without an implementation. With them, the
//! compiler can check the types of the proofs, which needs neither Kani nor a container. Only Kani
//! checks that a type has arbitrary values.
#![no_std]

extern crate kani_macros;

pub use kani_macros::*;

/// Returns any value.
pub fn any<T>() -> T {
    unimplemented!()
}

/// Returns any value that meets a condition.
pub fn any_where<T, F: FnOnce(&T) -> bool>(_condition: F) -> T {
    unimplemented!()
}

/// Excludes all executions in which the condition is false.
pub fn assume(_condition: bool) {}

/// Requires that an execution exists in which the condition is true.
#[macro_export]
macro_rules! cover {
    () => {};
    ($condition:expr $(, $message:literal)?) => {{
        let _: bool = $condition;
    }};
}
