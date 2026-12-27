# 0168: Assembly after the create response

**Context.** After [decision 0095](0095-work-deferred-until-after-the-create-response.md), `create`
took 1.27 ms on the lab host. On the AWS servers it took 0.72 ms (Intel) and 0.86 ms (AMD), compared
with 0.55 and 0.51 ms for Firecracker, and 0.48 and 0.39 ms for Cloud Hypervisor. A trace of one
call showed about 100 short system calls, none of which dominates: the files of the spec, 25 event
file descriptors, an io_uring instance, and the state of the first vCPU.

**Choice.** `create` answers as soon as the spec, its files and the kernel are known to be valid.
The devices and vCPUs are created after the response, by the control thread.

- **`create` still reports every error in the spec.** It opens and locks all files, checks the boot
  files, and generates the missing names, IDs and MAC addresses. The response contains the final
  spec.
- **Some specs are assembled before the response.** Only the vCPUs show whether the host supports a
  CPU profile, nested virtualization or performance counters. Only a connection shows whether a
  vhost-user back end has the right type. A spec with more than 27 devices in its lists may need
  more than the 31 PCI slots.
- **Every later request waits for the assembly.** The server completes the creation before it
  processes a request of any client, so no operation finds a VM without devices.
- **If the assembly fails, the VM has stopped.** The remaining causes are limits of the host, such
  as the number of open files. The next `start` returns the cause.
- **`kiln run` is unchanged.** It has no client, and creates the devices while the loader reads the
  kernel.
- **The section header table of an ELF kernel is read with one system call**, instead of one for
  each of about 40 sections.

**Measured** with a client that sends both requests to an idle `kiln serve` (medians of 100
interleaved runs with 95% intervals; release builds; 512 MiB guest with a disk and vsock; Intel
Pentium J5040):

| Request | Before | After |
|---|---:|---:|
| `create` | 1.34 ms (1.29 to 1.44) | 0.86 ms (0.85 to 0.89) |
| `start`, immediately afterwards | 2.20 ms (2.03 to 2.34) | 2.59 ms (2.44 to 2.64) |
| Both | 3.65 ms (3.46 to 3.84) | 3.50 ms (3.36 to 3.61) |

**Rejected.**

- *Creation of the VM in `start`*, as in the other two VMMs. An idle VM would then be slower to
  start, although nothing else needs the time in between.
- *A pool of event file descriptors and io_uring instances* in the idle process. It would shorten
  only a part of the work, and its size would depend on the spec.

**Cost.** A `start` that immediately follows `create` waits for the assembly. The sum of both is not
larger.
