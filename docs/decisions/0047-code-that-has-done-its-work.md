# 0047: Unmapping start-up code

**Context.** Two seconds after start, a VM process used 3 MiB on top of its guest memory, and
2.6 MiB of that was the program itself. Linux maps the 64 KiB around each page that is accessed, so
nearly the whole program is mapped after start-up, including code that a VM process never runs, such
as TLS. Every new feature would have increased the size of each VM.

**Choice.** Two seconds after start, when the long turns of
[decision 0035](0035-long-turns-while-a-vm-starts.md) end, the loader thread advises the host kernel
that the program's code and constants are not needed (`MADV_DONTNEED`). Whatever Kiln then needs to
serve the guest is faulted back in from the page cache, 64 KiB at a time.

Only read-only segments are unmapped. Their contents are identical to the bytes in the file, so any
thread can continue running at any time.

**Measurements.** Taken on the lab host with an idle 512 MiB guest. Values are medians of 6
alternating runs.

| | Before | After |
|---|---:|---:|
| Memory overhead beyond guest memory | 2.94 MiB | 1.08 MiB |
| TCP, guest to host | 13.7 Gbit/s | 13.5 Gbit/s |
| TCP, host to guest | 22.5 Gbit/s | 23.0 Gbit/s |
| TCP, request and response | 57.9 µs | 57.7 µs |

Boot has finished by then, so boot time is unchanged.

**Savings and their limits.** The pages stay in the page cache, and all processes running the same
program share them. A host with many VMs therefore gains little: about 2 MiB in total, plus some
page table memory per VM. The host can reclaim the unmapped pages more easily, because no process
has them mapped. The figure for each VM drops because it counts mapped memory.

**Longer benchmark delay.** The benchmark used to measure a guest half a second after boot. It now
does so after three seconds, for all three VMMs. A VM lives longer than its start-up, and Kiln does
not unmap the code earlier because that would add to boot time.

**Known limitation.** Debugger breakpoints are modifications to the code, so they are lost when it
is unmapped. Set breakpoints after the first two seconds.
