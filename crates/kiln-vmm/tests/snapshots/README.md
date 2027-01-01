# Release snapshots

Each directory here holds the files written by one Kiln release, and the test
[`released_snapshots.rs`](../linux_guests/released_snapshots.rs) restores from them. This enforces
the guarantee in [the snapshot
format](../../../../docs/snapshot-format.md#version-compatibility): the snapshots of a major version
are readable by every release of that major version and of the next.

- `full` and `incremental` form a snapshot chain of a VM with one device of each type.
- `queues` holds the guest memory pages that contain the device queues, as of the end of the chain.
  The rest of guest memory is omitted: it has no format, and would be 40 MB.

**Before each minor release**, generate its snapshots:

1. Check that `NEWEST` in `crates/kiln-snapshot/src/format.rs` is higher than the format of the
   previous release, if the machine state, the spec or the virtio features have changed.
2. Run `cargo xtask test -- snapshots_of_this_version_can_be_stored`.
3. Copy `.lab/results/lab/test-logs/snapshot-of-this-version` to a new directory here, named
   after the release (for example, `1.0`).
4. Add the directory to `RELEASES` in the test.

The snapshots never change after the release. A directory is removed when `OLDEST` in
`crates/kiln-snapshot/src/format.rs` indicates that its format is no longer read.
