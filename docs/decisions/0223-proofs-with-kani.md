# 0223: Proofs with Kani

**Context.** A guest chooses addresses, offsets, sizes and indexes, and Kiln checks each of them
before an access. A wrong check is often wrong for only a few values, such as a sum that overflows
or a range that ends one byte too late. Property tests and fuzz targets ([0025](0025-fuzzing.md))
try random values, and can miss them.

**Choice.** [Kani](https://model-checking.github.io/kani/) proves these checks. It translates a
function to a formula and searches for any input that violates an assertion, overflows, panics or
accesses memory out of bounds. The proofs cover:

| Crate | Proven for every value from the guest |
|---|---|
| `kiln-memory` | A range for a system call, a copy and a change of plugged blocks stay in their region. |
| `kiln-virtio` | Accesses to a queue stay in its validated parts. A chain has a limited size, and its parts are exactly its bytes. |
| `kiln-block`, `kiln-overlay` | A request stays on its disk, and each operation of the kernel within the data of its file. |
| `kiln-pci`, `kiln-bus` | An access reaches only the registers at its address. A BAR stays aligned and in its window. |

- **The proofs run the production code**, in modules `proofs` next to it, which are compiled only
  with `cfg(kani)`. As children of the module, they can check private functions.
- **Each assumption names the code that guarantees it.** Where possible, a proof calls this code
  itself, such as the check of a memory layout.
- **Each proof has a cover property.** Contradictory assumptions make any proof succeed. Kani
  reports an unreachable cover property, but still succeeds, so `cargo xtask prove` fails in this
  case.
- **Loops have small bounds**, such as three memory regions, three buffers or a copy of 16 bytes.
  The comment of each proof states what remains unproven. Addresses and offsets have no such bound.
- **Large functions are proven in parts.** A proof can replace a function that another proof covers,
  or a read of guest memory. Such a read returns any value, so the proofs include a guest that
  changes its memory between two reads.
- **The proofs run in a container.** Kani cannot cross-compile, and most of the crates require
  Linux. `lab/proofs/Dockerfile` pins Kani for Macs, Linux and CI.
- **The proofs are not a part of `cargo xtask check`**, because they take minutes and need Docker.
  The workflow *Prove* runs them for each pull request.

**Rejected.**

- *Kani on the Mac without a container.* Only the crates that also compile for macOS would have
  proofs, which excludes `kiln-memory`, `kiln-virtio`, `kiln-block` and `kiln-pci`.
- *Function contracts.* They let a proof replace a function by its specification. Only few functions
  are replaced, and stubs suffice for them. Both are unstable features of Kani.
- *Verus or Creusot.* They prove loops without bounds, but require annotations in the production
  code, and support a smaller part of Rust.

**Proof.** A bug was planted for each proof, such as an inclusive bound in place of an exclusive
one, a sum that wraps or a missing check of the alignment. Every proof failed. One planted bug first
had no effect: if the sum of a sector and a number of sectors wraps, the multiplication by the size
of a sector refuses the same request.

**Known limits.**

- Kani treats atomic operations as sequential. Loom covers the concurrency of a queue.
- The proofs do not cover the kernel, KVM and the processor.
- Kani uses its own version of the Rust compiler, and glibc instead of musl.
- `cargo xtask check` only checks the types of the proofs, with declarations of the functions of
  Kani. If a change of the code makes a proof fail, only `cargo xtask prove` reports it.
