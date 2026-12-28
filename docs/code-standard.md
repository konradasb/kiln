# Code standard

Readable code matters as much as speed in Kiln. Code that works but reads badly is not finished.
Every change must meet this standard before it is committed.

## Layout

- A Cargo workspace of crates, each named for the one thing it does.
  [ARCHITECTURE.md](ARCHITECTURE.md) explains the split.
- Use the Rust 2018+ module style: `foo.rs` alongside `foo/`. Do not use
  `mod.rs`.
- Keep files small and focused. A file over about 500 lines, or a function
  over about 60, is a sign to split it. A file must never become a dumping
  ground like `device_manager.rs`.
- There are no `utils`, `common`, `helpers`, `misc` or `types` modules.
  Every module says what it holds.
- Visibility is as narrow as possible: `pub(crate)` by default, and a small,
  deliberate public API per crate.

## Naming

Names follow the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/naming.html).

- Use full words. The only abbreviations allowed are established domain
  terms: `vcpu`, `irq`, `gsi`, `mmio`, `pio`, `pci`, `acpi`, `kvm`, `virtio`,
  `uffd`, `numa`, `tsc`. There are no `cfg`, `mgr`, `ctx`, `buf`, `tmp`, `val`
  or `res`.
- Names say what something is or does. They are not vague `Manager`,
  `Handler`, `Helper`, `Data` or `Info` suffixes, unless the word is the
  precise one.
- Conversions follow the `as_`/`to_`/`into_`/`from_` conventions. Getters
  have no `get_` prefix. Booleans read as predicates (`is_running`,
  `has_backing_file`).
- Units are in the type, never left implicit:
  - guest addresses and sizes are newtypes (`GuestAddress`, `ByteSize`), and
    durations are `Duration`;
  - where a raw integer is unavoidable, the name carries the unit
    (`timeout_ms`).
- Use enums, not boolean flags, for modes and states. Model state machines
  (VM lifecycle, virtio device status) as types, so invalid transitions don't
  compile.

## Errors and panics

- Each crate has its own error enums (`thiserror`), with variants that say
  what failed and carry the context (which device, which address).
- Library crates have no `anyhow`.
- `unwrap`, `expect` and `panic!` are allowed in non-test code only for an
  invariant that is proven locally, with a comment saying why it holds.
- **The guest is hostile.**
  - Every value the guest controls is validated: descriptor chains,
    addresses, lengths, register writes, config space and queue sizes.
  - Arithmetic on guest values is checked.
  - No guest action can panic the VMM, allocate memory without bound or
    block other devices.

## `unsafe`

- Confine `unsafe` to small, named modules.
- Every `unsafe` block has a `// SAFETY:` comment proving it is sound.
- Crates without `unsafe` start with `#![forbid(unsafe_code)]`.
- Enable `unsafe_op_in_unsafe_fn` and `clippy::undocumented_unsafe_blocks`.

## Lints and tools

- Set lints at workspace level in `Cargo.toml`. CI denies warnings for:
  - `clippy::pedantic`;
  - `clippy::unwrap_used`, `expect_used`, `as_conversions`,
    `undocumented_unsafe_blocks` and `missing_docs_in_private_items`
    (relaxed where noisy, by recorded decision);
  - `arithmetic_side_effects` in guest-facing code;
  - `missing_docs` and the rustdoc lints.
- `rustfmt` with a committed `rustfmt.toml`.
- A line of a comment has at most 100 columns, except for tables and URLs.
  `rustfmt` ignores comments, so `cargo xtask check` measures them.
- Pin the stable toolchain in `rust-toolchain.toml`; use edition 2024.

## Documentation

- Every public item has rustdoc.
- Every module starts with a comment on what it is for and why it is shaped
  that way.
- Comments explain why, not what.
- Every crate has a `README.md` for an engineer who has used VMMs but has
  never written one, and does not read Rust. In this order, it gives:
  - the problem that the crate solves, with a measured number;
  - the host and KVM background that such a reader lacks;
  - how the crate works, with diagrams;
  - how it fails;
  - how it compares with Firecracker and Cloud Hypervisor;
  - a map of its files, its tests and its decisions.

  [`crates/kiln-paging/README.md`](../crates/kiln-paging/README.md) is the
  reference. A small crate keeps only the parts that apply.
- The `description` in each `Cargo.toml` is a noun phrase that names what
  the crate does, like the first line of its README.

## Writing

- Prose meets the same standard as code. This covers the README, docs,
  decision records, rustdoc, comments, CLI help, error
  messages, commit messages and issue titles.
- Write standard technical English, as in the Linux kernel documentation
  or the Rust reference: precise, terse and idiomatic. An engineer who works
  on Firecracker or Cloud Hypervisor should find nothing odd in it.
- Use the established term, never a description of it: untrusted code, not
  "code that nobody has read"; running VM, not "VM that runs"; clone,
  restore, rootfs, copy-on-write, queue depth. Do not simplify jargon away.
- Give every sentence a clear subject. Do not write "it", "one" or "those"
  where a noun belongs. A comment that makes sense only after reading the
  code is rewritten.
- Use adjectives and compound nouns where English does: "a stopped VM", not
  "a VM that has stopped"; "the console log", not "output that a file
  keeps".
- One idea per sentence; no chains of comma-joined clauses. Use lists for
  parallel items.
- Every number carries its unit, what it is compared with, and the
  conditions it was measured under.
- Headings, decision titles and file names are noun phrases: `lazy-restore`,
  not `restored-memory-comes-when-it-is-wanted`.
- Commit subjects name the change in technical terms:
  `feat(net): Add egress allowlist with live updates`, not
  `feat(net): Say what a guest may reach`.
- The README is written to win users: a one-line tagline, the headline
  features with measured numbers, a short demo, then install and the quick
  start. It is confident and concrete, with no adjective that lacks a fact
  behind it.
- [forks.md](forks.md) and [snapshots.md](snapshots.md) are the reference for tone.

## Dependencies

- Few, and each justified.
- `cargo-deny` checks licences, advisories, bans and duplicates.
- No general-purpose async runtime in the VMM process. Use explicit threads,
  epoll and io_uring; change this only by a recorded decision backed by a
  benchmark.

## Tests

- Unit tests next to the code.
- Integration tests that boot real guests on KVM.
- Property tests (`proptest`) for parsers and state machines.
- `cargo-fuzz` targets for every guest-facing device path and every API or
  snapshot parser.
- Proofs with Kani for the arithmetic on addresses and offsets from the guest, in modules named
  `proofs`. Each has a `kani::cover!`, and names the code that guarantees each assumption.
- `loom` or similar where lock-free code exists.
- Miri for the `unsafe` modules that can run under it.

## Self-review

- Before each commit, read your diff against this standard as a strict
  reviewer would, and fix what it finds. Run the `code-review` and
  `simplify` skills if they are available.
- At each milestone, re-read whole crates for naming drift, duplication and
  files that have grown too big. Refactor them then, not later.
