# kiln-test-process

Tests in a process of their own.

**Used by** tests that depend on the end of a file · **Any host** · **No `unsafe`**

The tests of a program run in parallel threads of one process, so they share its open files. A
process that one test creates starts with a copy of all of them, including those of the other tests.
It closes the copies, but only after its start:

- A connection, a lock or a claim of another test lasts until the new process has closed its copy.
- The new process waits if the storage of such a file does not respond.

`in_own_process` runs a test in a new process, in which no other test runs:

```rust
#[test]
fn the_end_of_a_connection_is_noticed() {
    in_own_process(|| {
        // ...
    });
}
```

The function starts the test program again with the name of the test, which it derives from the type
of the closure. The closure must therefore be in the test function itself. The output of the new
process becomes that of the test.

A test needs this function if it does one of the following, and another test of the same program
creates a process:

- It closes a file and then checks the effect at once. A check that waits for the effect needs
  nothing.
- It has a file on storage that does not respond.

An explicit unlock ends a lock despite the copies, so such a test needs nothing either.
