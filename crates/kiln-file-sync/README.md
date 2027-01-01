# kiln-file-sync

Durable writes to files, also through the volatile cache of a drive.

**Used by** all crates that store data of a VM, such as `kiln-block`, `kiln-overlay` and
`kiln-snapshot` · **Linux and macOS** · **`unsafe`** only for `sync_file_range`

## The problem

A guest that receives the answer to a flush relies on its data after a power failure. The same
applies to a user whose snapshot has been reported as complete. The host therefore has to write its
page cache, and the volatile cache of the drive, before Kiln answers.

macOS has two operations for this purpose, and each is wrong for some file systems:

| Operation | Data afterwards | Support |
|---|---|---|
| `fsync` | possibly in the volatile cache of the drive | all file systems |
| `fcntl` with `F_FULLFSYNC` | on the drive | not on some file systems, such as SMB with some servers |

The standard library of Rust uses only `F_FULLFSYNC`. On a file system without support for it, every
flush of a disk and every snapshot would fail.

## How it works

`sync_all` and `sync_data` correspond to the methods of the standard library with these names. On
macOS, they use `F_FULLFSYNC`, and `fsync` if the file system does not support this operation. The
standard library of Go does the same. On Linux, they are `fsync` and `fdatasync`, which include the
cache of the drive.

`move_to_free_path` gives a complete file its final name, and never replaces another file. Kiln
writes a new file under a temporary name first, so that a crash leaves no partial file under the
final name.

`write_new_file` does all of this for a new file, and makes its name durable with a sync of the
directory. `sync_directory_of` is this last step alone.

`begin_write_back` and `check_write_back` use `sync_file_range` of Linux. The first one starts to
write data without waiting. The second one reports whether the host has lost data of the file since
the last report, which neither writes nor waits. Both do nothing on macOS.

`clippy.toml` forbids the methods of the standard library in the whole workspace.

## How it fails

- **A sync fails.** The system reports lost data only once, and a second sync can succeed without
  the data. Callers must not repeat a failed sync, and must report the failure.
- **The file system supports only `fsync`.** The data can be in the volatile cache of the drive. The
  user learns nothing of it.

## Compared with Firecracker and Cloud Hypervisor

Both run only on Linux, and use the methods of the standard library.

## Tests

```bash
cargo test -p kiln-file-sync
```

A device file without support for `F_FULLFSYNC` replaces such a file system on macOS.
