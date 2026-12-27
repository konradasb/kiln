# 0205: Kernel check on the control thread

**Context.** After [decision 0168](0168-assembly-after-the-create-response.md), the control thread
still waited in `create` for the loader thread, which checked the kernel. A trace on an Intel server
(m7i.metal-24xl) showed the loader's first system call 0.12 ms after the control thread had woken
it. The check itself is short: it reads the headers of the kernel file.

**Choice.** If a client waits for the response to `create`, no other thread takes part in the call.

- **The control thread checks the boot files.** The loader thread waits until the response has been
  sent, and determines the addresses of the images again before it loads them. If a file has become
  invalid in the meantime, the start of the guest fails.
- **The loader thread opens the page table of the process**, which only the reclaim of memory and
  the repair of huge pages need.
- **A new connection is answered in the turn that accepts it.** The server previously accepted all
  waiting clients before it read the first request.
- **The idle process allocates the stack of the request in advance**, and the warning about the
  format of a raw image follows the response.
- **`kiln run` is unchanged.** It has no client, and its loader checks the kernel while the devices
  are created.

**Rejected: allocation of the guest memory by the loader thread.** The control thread opened the
other files in the meantime, and then waited for the memory and the kernel check. The result depends
on the time that a thread needs to wake:

| `create`, median with 95% interval | Loader allocates and checks | Control thread does both |
|---|---:|---:|
| Intel server, first series | 0.441 ms (0.439 to 0.443) | 0.345 ms (0.343 to 0.350) |
| Intel server, second series | 0.447 ms (0.438 to 0.454) | 0.347 ms (0.343 to 0.355) |
| Intel Pentium J5040, CPUs kept awake | 0.451 ms (0.441 to 0.455) | 0.506 ms (0.496 to 0.516) |

Each series has interleaved runs of both release builds: 50 on the server, 40 on the Pentium. The
server ran at a constant clock without turbo. The guest had 512 MiB, a disk and vsock. Both builds
also had the function order that is described below.

**Rejected: a function order for the linker.** A linker script placed the 510 functions that
`create` uses next to each other, because most of the remaining time is spent on instruction cache
misses. A longer script contained 1,448 functions, including those of a snapshot and a restore. The
script would have to be generated again after changes of the code or the compiler.

| `create` on the Intel server, 50 runs | First series | Second series |
|---|---:|---:|
| Before this decision | 0.464 ms (0.462 to 0.468) | 0.475 ms (0.471 to 0.483) |
| **This decision** | 0.352 ms (0.349 to 0.356) | 0.365 ms (0.355 to 0.371) |
| With the order of 510 functions | 0.341 ms (0.339 to 0.344) | 0.352 ms (0.345 to 0.357) |
| With the order of 1,448 functions | 0.345 ms (0.343 to 0.349) | 0.348 ms (0.346 to 0.352) |

The order saves 0.01 to 0.02 ms, which does not justify a generated file of this size.

**Cost.** The boot files are checked twice for a VM that a client creates. The second check follows
the response.
