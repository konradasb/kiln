# kiln-program-memory

Release and advance mapping of the memory of program code.

**Used by** `kiln-vmm` · **Linux only** · **`unsafe`** in `mapped_file.rs`

## The problem

Each VM has its own VMM process, so the memory of the process counts once for each VM. In an idle VM
with a 512 MiB guest, this was 2.94 MiB, and most of it was the program itself: code to parse
options, read the spec and load the kernel, which never runs again.

After the release of this memory, the VM needs 1.08 MiB (medians of 6 alternating runs, Intel
Pentium J5040, [decision 0047](../../docs/decisions/0047-code-that-has-done-its-work.md)).
Throughput and latency of the network did not change measurably.

## Background: how a program is loaded

**On demand.** Linux does not read a program into memory at the start. It maps the file, and loads
each page when the program first accesses it. The first access causes a *page fault*, which the
kernel handles.

**Fault-around.** To save faults, the kernel also maps the surrounding 64 KiB if they are in the
page cache. After a short time, nearly the whole program is mapped, including code that never ran.

**The page cache** keeps the contents of files in memory. All processes of one program share its
pages there, so they exist once on the host.

## How it works

`unmap_unused` finds the read-only segments of the program, and calls `madvise(MADV_DONTNEED)` for
them. The kernel removes the pages from the process. The next access to a page causes a fault, and
the kernel maps it again from the page cache, which takes about 1 µs for each 64 KiB.

```text
start of the VM             after 2 s                    later
[parse|spec|boot|serve]  →  [     |    |    |     ]  →  [     |    |    |serve]
 all of it mapped            nothing mapped              only what runs is mapped
```

- **It is safe at any time.** The contents of the pages are identical to the file. Other threads can
  run the affected code during the call.
- **Only read-only segments** are released. Variables are in writable segments and stay.
- **Kiln calls it 2 s after the start** of a VM, when the guest has normally booted. An earlier call
  would add page faults to the boot.

`map_ahead` does the opposite: it maps the same segments with `madvise(MADV_POPULATE_READ)`. An idle
`kiln serve` process calls it before a client sends the first request. The request then causes no
page faults in the program code, and `create` takes 1.27 ms instead of 1.42 ms (medians of 175
interleaved runs, Intel Pentium J5040, guest with 512 MiB). The code is unmapped again 2 s after the
start of the VM.

**What the host gains.** The pages stay in the page cache and are shared, so the host saves little
memory directly. However, it can more easily reclaim pages that no process has mapped. The memory of
a VM process also stops growing with each new feature.

## How it fails

- **The kernel rejects the request.** The functions return an error, and the program continues.
  Linux maps its pages at the first access, as usual. `map_ahead` requires Linux 5.14. Kiln logs the
  error at debug level.
- **The program is not in the page cache.** `map_ahead` then reads it from the storage. Kiln calls
  the function in the loader thread, so the control thread does not wait.
- **A debugger has set breakpoints.** They are modifications of the code, and are lost. Set
  breakpoints after the first two seconds.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 do not release their program code. The total memory
overhead of an idle VM is 1.33 MiB for Kiln, 4.82 MiB for Firecracker and 9.92 MiB for Cloud
Hypervisor on an Intel server ([benchmarks](../../docs/BENCHMARKS.md)). Program code is only a part
of the difference.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | exports |
| `mapped_file.rs` | `unmap_unused`, `map_ahead` |

In `crates/kiln-vmm/src/machine`, `loader/start.rs` calls `unmap_unused`, and `provisions.rs` calls
`map_ahead`.

## Tests

```bash
cargo test -p kiln-program-memory    # on Linux
```

The tests check that the ranges contain code and constants but no variables, and count the page
faults after the release.

## Design decisions

- [0047](../../docs/decisions/0047-code-that-has-done-its-work.md): the measurements and the time of
  the release
- [0095](../../docs/decisions/0095-work-deferred-until-after-the-create-response.md): the work of an
  idle server before the first request
