# kiln-random

Random bytes from the kernel.

**Used by** all crates that need IDs, tokens or seeds · **Works on** Linux and macOS · **Uses
`unsafe`** for a system call on macOS

A forked VM process is an exact copy of its parent. A random number generator in the process would
therefore return the same numbers in the parent and in all children. Kiln requests each random
number from the kernel instead.

| Function | Linux | macOS |
|---|---|---|
| `random_bytes` | `getrandom`, which waits after the boot of the host until there is enough entropy | `getentropy` |
| `fill_now` | `getrandom` with `GRND_NONBLOCK` | `getentropy`, which never waits |

Neither opens a file, so a confined thread can use them. The virtio device that gives random numbers
to the guest is in [`kiln-entropy`](../kiln-entropy/README.md).
