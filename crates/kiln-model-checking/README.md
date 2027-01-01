# kiln-model-checking

Models of concurrent code with deliberate mistakes, for tests with loom.

**Used by** the tests of crates whose threads share state · **Any host** · **No `unsafe`**

A stress test rarely shows a lost wakeup or a missing memory barrier.
[Loom](https://github.com/tokio-rs/loom) runs a model once for each order of the accesses to shared
state, and for each value that a load may return under the C11 memory model. It reports a deadlock
if all threads sleep.

A model that passes can also be one that checks nothing. Each model therefore runs again with a
mistake in the production code, and must then fail. The primitives of this crate make the mistake, so
the production code stays as it is.

| Item | Purpose |
|---|---|
| `Mistake` | A mistake: accesses without an ordering, or events and condition variables that wake no thread |
| `Exploration` | The executions of a model: the mistake in them, and the maximum number of preemptions. It returns whether an outcome or a deadlock can occur |
| `AtomicBool`, `AtomicU64`, `AtomicUsize` | Atomics of loom, whose orderings a mistake removes |
| `SwappedBool` | An `AtomicBool` without values that loom permits and C11 forbids, for flags that threads store and swap |
| `channel` | A channel for messages, whose timeouts never end unless they are zero |
| `Condvar` | A condition variable of loom, whose timeouts never end |
| `Event` | An event of loom with the methods of [`kiln-event`](../kiln-event) |

## How a crate uses it

The files with the shared state import their primitives from a module `synchronization` of the
crate. A model is an integration test that includes these files with `#[path]`, and has a module
`synchronization` of its own with the primitives of this crate:

```text
src/joint_flushes.rs ──use crate::synchronization──▶ src/synchronization.rs          std, kiln-event
        ▲
        └── #[path] ── tests/…_model/main.rs ──────▶ mod synchronization             kiln-model-checking
```

The crate is empty without the configuration `loom`. `cargo xtask check -- "concurrency models"` runs
all models. The command for one of them is:

```bash
RUSTFLAGS="--cfg loom" cargo test -p kiln-block --test joint_flushes_model
```

Loom does not explore load buffering, and it limits a model to five threads. The time grows
exponentially with the number of accesses, so large models have a maximum number of preemptions.
