//! The attributes of Kani that the proofs use. They have no effect.

// Without Cargo, the compiler does not add this crate by itself.
extern crate proc_macro;

use proc_macro::TokenStream;

/// Declares attributes that return their item without a change.
macro_rules! declare {
    ($($name:ident)*) => {
        $(
            #[proc_macro_attribute]
            pub fn $name(_arguments: TokenStream, item: TokenStream) -> TokenStream {
                item
            }
        )*
    };
}

declare!(proof should_panic solver stub unwind);

/// Accepts types that a proof requests from `kani::any`.
#[proc_macro_derive(Arbitrary)]
pub fn arbitrary(_item: TokenStream) -> TokenStream {
    TokenStream::new()
}
