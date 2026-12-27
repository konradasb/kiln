# 0003: `unwrap`, `expect` and `panic` in tests

**Context.** The code standard denies `unwrap_used` and `expect_used`, but allows them in tests. We
also deny `clippy::panic`.

**Choice.** `clippy.toml` allows all three inside tests. No other lint is relaxed for the whole
workspace. An exception elsewhere requires an `#[expect(..., reason = "...")]` at the narrowest
scope.

**Why.** A panicking test is a failing test, which is the purpose of a test.
