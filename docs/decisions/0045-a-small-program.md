# 0045: Size optimisation for run-once code

**Context.** A VM's memory overhead (memory used beyond guest memory) grew from 2.76 to 3.33 MiB
within a day of new features. Private memory hardly grew. The growth was in the binary: 2.7 MiB of
machine code, nearly all of which Linux maps, because it maps 64 KiB around each page that is used.
VMs share this memory, so it does not affect density, but it does affect the footprint of a single
VM.

Most of that code parses specs and flags or prints JSON. None of it runs while a guest is running.

**Choice.** In release builds:

- The profile is at level 3, as are the crates that serve a running guest and the third-party crates
  that they call.
- All other crates are at level `z`: the CLI, the spec, the API and their dependencies.

To support this, the CLI is a separate crate, and the `kiln` crate contains only `main`.

**Measurements** on the lab host. Values are medians of runs that alternated between the two builds:
12 to 16 runs (8 for launches), 16 for the disk and 6 for the network.

| | All at level 3 | This choice |
|---|---:|---:|
| Memory overhead per VM | 3,372 KiB | 2,508 KiB |
| Binary size | 3.58 MB | 2.46 MB |
| VMM startup | 8.4 ms | 8.5 ms |
| Cold boot | 112.3 ms | 111.5 ms |
| Launch rate | 15.3 VMs/s | 15.3 VMs/s |
| TCP, guest to host | 13.7 Gbit/s | 13.6 Gbit/s |
| TCP, host to guest | 22.9 Gbit/s | 23.2 Gbit/s |

Disk performance is bimodal across runs, at about 61,000 and 100,000 reads per second at a queue
depth of 32. Both builds show both modes.

**Rejected alternative: slower.** With the profile at `s` or `z`, and only the guest-serving crates
at level 3, boot took 9 ms longer and the launch rate fell to 14.3 VMs per second. The final
whole-program optimisation pass (`lto = "fat"`) runs at the profile's level, and below level 3 no
loop is vectorised.

**Adding a crate:** a third-party crate that a running guest waits on needs an entry in `Cargo.toml`
that sets it to level 3.

**One deserializer per type** (added on 2026-12-24). The compiler generates the code that reads a
type again for each deserializer: 1.06 of the 5.70 MB of machine code were in such functions. The
state of a machine was read by two, the second only for snapshots of an older format. Such a state
is now upgraded, serialised again and read by the first. Documents with a spec are read only by
`kiln_spec::read_json` and `read_value`.

| Medians of interleaved runs of both builds | Before | After |
|---|---:|---:|
| Binary size | 7.27 MB | 6.84 MB |
| VMM startup, 120 runs | 8.39 ms | 8.90 ms |
| Restore to running, 512 MiB guest, 30 runs | 4.56 ms | 4.77 ms |
| Memory overhead per VM, 30 runs | 1.25 MiB | 1.28 MiB |

The 95% intervals of both times overlap. The overhead differs by 28 KiB of shared program code,
which depends on the 64 KiB blocks that the used functions fall into. Private memory is the same.
