# kiln-snapshot

Snapshot format, with support for older versions.

**Runs in** the VM process, the CLI and the SDK · **No `unsafe`**

## The problem

A snapshot contains a complete VM: its memory, its devices and its processors. Users keep snapshots
for a long time, copy them between hosts and restore them with newer versions of Kiln. The format
must therefore solve three problems:

- **Upgrades.** Each release changes details of the devices. Old snapshots must remain usable.
- **Damage.** An incomplete copy must not result in a subtly broken guest.
- **Size.** A VM can have many gigabytes of memory, of which only a small part changes between two
  snapshots.

The benefit of the third point: a full snapshot of a guest with 512 MiB took 241.6 ms. A subsequent
incremental snapshot of the idle guest took 37.9 ms. (Medians of 30 runs, on an Intel Pentium J5040
with a SATA disk.)

## Background: parts of a snapshot

A *full* snapshot is a copy of all memory. An *incremental* snapshot contains only the pages of 4
KiB that have changed since a previous snapshot, its *parent*. Several of them form a *chain*. A
restore requires all snapshots of the chain.

A *sparse* file has holes: regions without data, which occupy no space on the disk and read as
zeros.

A *checksum* is a short number that is computed from data. If the data changes, the checksum does
not match any more.

## How it works

A snapshot is a directory. [docs/snapshot-format.md](../../docs/snapshot-format.md) specifies the
format for other programs.

```text
web-snapshot/
├── state           metadata, and the state of devices and vCPUs     written last
├── memory          guest memory, as a sparse file
├── changed-pages   the page map, for incremental snapshots
├── disk-ID         the changed sectors of a disk
└── working-set     the pages that the guest uses first, optional
```

**`state` has two lines of JSON.** The first line contains the metadata: ID, parent, Kiln version
and memory size. Its fields never change, so each version of Kiln can identify each snapshot, and
other programs can manage snapshots. Its last field is a checksum of the line itself. The second
line contains the state of the machine, and is private to Kiln.

**Upgrades step by step.** The format has one version number. If a release changes the machine
state, it also contains a function that converts the previous format:

```mermaid
flowchart LR
    f1["format 1"] -->|step| f2["format 2"] -->|step| f3["format 3"] -->|step| f4["format 4"]
```

The devices therefore only need to know the newest format. The tests restore snapshots from each
release.

**Search in a chain.** A page comes from the newest snapshot that contains it. The page map has one
bit per page: 128 KiB for 4 GiB of memory.

```text
page              0  1  2  3  4  5  6  7
newest snapshot         ■        ■             from the newest snapshot: 2 and 5
its parent           ■  ■                      from its parent: 1
full snapshot     ■  ■  ■  ■  ■  ■  ■  ■       from the full snapshot: all others
```

The holes in the memory file are not sufficient for this purpose. Many copy programs replace zeros
with holes. A page that was overwritten with zeros would then appear unchanged. Kiln also writes
zeros to small gaps between changed pages, which joins two disk requests into one.

**Streams.** A snapshot can also be sent through a pipe or a network connection. A stream contains
the same files in sequence, and a checksum of all data at the end.

**Working set.** Shortly after a restore, a guest uses only a small part of its memory. Kiln can
record these pages, and load them in advance in later restores.

## How it fails

- **The host crashes, or Kiln is killed:** the file `state` is written last, and contains its own
  size and checksum. An incomplete snapshot is therefore detected.
- **The snapshot comes from a newer Kiln:** an older version rejects it, and the error names the
  version that wrote it. It never ignores unknown data.
- **The metadata or the machine state is damaged:** each line has a checksum, which detects this. A
  restore reads only the metadata of the parents, and verifies it. A checksum does not detect
  intentional changes, because an attacker can also change the checksum. Kiln therefore also
  validates all values.
- **The memory file is damaged:** Kiln does not detect this. A checksum would require a read of the
  complete file, but a restore usually reads only the pages that the guest needs. Streams have a
  checksum of all data.
- **The working set is damaged or missing:** the restore ignores it, and is slower.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Machine state | JSON with migration steps | `bitcode` (binary) | JSON |
| Older snapshots | the same and the previous major version | same major and equal or lower minor version of the format | two previous major releases, documented for live migration |
| Incremental snapshots | yes | developer preview | no |
| Restore from a chain | directly | after a merge with `snapshot-editor` | no |
| Disks in the snapshot | yes | no | no |
| Stream format | yes | no | the live migration protocol |

The documentation of Firecracker states that its encoding does not allow compatible changes. Most
changes to the state therefore require a new major version.

## Code map

| File | Contents |
|---|---|
| `state_file.rs` | reading and writing `state` |
| `description.rs` | the metadata |
| `format.rs`, `format/` | the format versions and migration steps, and the record of the types of each format |
| `page_set.rs` | the page map |
| `memory_chain.rs` | the search in a chain |
| `disk.rs` | the disks of a snapshot |
| `snapshot_directory.rs` | creating the directory, and removing it after an error |
| `records.rs` | the lines and data of a stream, which `kiln-migration` also uses |
| `stream.rs`, `stream/` | the stream format |
| `working_set.rs` | the working set |
| `checksum.rs` | the CRC-32 checksum |

The types of the machine state are in the crates of the devices. [`kiln-vmm`](../kiln-vmm) creates
and restores snapshots.

## Tests

```bash
cargo test -p kiln-snapshot
```

- Property tests change and truncate files. No input may cause a crash, and every change of the
  machine state must be detected.
- The types of the machine state, which are in many crates, are compared with a record of each format
  (`src/format/state_types/`). An accidental change fails, and so does a new field without a default
  value if the step between the formats converts nothing.
- `crates/kiln-vmm/tests/snapshots/` contains snapshots from previous releases, which must remain
  readable.
- The fuzz target `snapshot` reads arbitrary files, chains and streams.

## Design decisions

- [0048](../../docs/decisions/0048-the-snapshot-format.md): the format, and its compatibility
- [0050](../../docs/decisions/0050-who-opens-the-files-of-a-snapshot.md): the client opens all files
- [0054](../../docs/decisions/0054-incremental-snapshots.md): incremental snapshots
- [0066](../../docs/decisions/0066-disks-in-snapshots.md): disks
- [0070](../../docs/decisions/0070-a-restore-reads-the-working-set-ahead.md): the working set
- [0086](../../docs/decisions/0086-merged-snapshots.md): merging a chain
- [0097](../../docs/decisions/0097-snapshot-streams.md): streams
