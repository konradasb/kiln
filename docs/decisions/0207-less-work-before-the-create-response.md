# 0207: Less work before the create response

**Context.** On Graviton3, Cloud Hypervisor answered `create` sooner than Kiln: after 0.195 ms
instead of 0.218 ms. Cloud Hypervisor only stores the configuration in this call. Kiln opens all
files and checks the kernel, so that every error is reported there
([decision 0095](0095-work-deferred-until-after-the-create-response.md)). Of the CPU cycles that
Kiln spent in user mode, 60% were waits for instructions. Code that runs once for a request is
rarely in the caches of the CPU, so the time depends on the amount of code that runs. An instruction
profile showed work without a purpose for the client:

- the spec was copied six times, twice of them only to read the paths in it;
- the JSON parser copied each field name and string, and kept objects in ordered maps;
- the first use of the clock searched the vDSO of the kernel, with two page faults.

**Choice.**

- **The parsed JSON borrows its strings from the request**, and keeps the fields of an object in a
  list. One pass over the spec checks the paths and finds the file descriptors.
- **The spec is copied twice,** for the VM and for the response. The planned machine leaves the spec
  to its caller, and the server moves the origin of the VM.
- **The idle process prepares more:** the channel for machine events, a socket for vsock with its
  final permissions, and the clock.
- **The advice about guest memory follows the response.** Until then, the kernel does not know that
  the memory should have huge pages and is excluded from core dumps. Nothing accesses the memory
  before the advice.
- **A rename gives a socket its name.** `RENAME_NOREPLACE` replaces a hard link and the removal of
  the temporary name. On a file system without this flag, the socket is still linked.

**Measured** with `kiln-bench` on Graviton3 (c7g.metal, constant clock, 60 runs of each program in
blocks of 10, medians with 95% intervals):

| | `create` | `create` and `boot` |
|---|---:|---:|
| Before this decision | 0.217 ms (0.215 to 0.218) | 0.957 ms (0.952 to 0.966) |
| With fewer copies and the rename | 0.198 ms (0.197 to 0.199) | 0.941 ms (0.931 to 0.948) |
| **This decision** | 0.183 ms (0.182 to 0.186) | 0.933 ms (0.925 to 0.940) |
| Cloud Hypervisor 55.0 | 0.195 ms (0.193 to 0.196) | 4.151 ms (4.146 to 4.154) |
| Firecracker 1.19.0 | 0.339 ms (0.336 to 0.341) | 4.022 ms (4.006 to 4.034) |

The published series of 1.0.0 interleaves the VMMs run by run. There, Cloud Hypervisor is ahead on
Graviton3: `create` takes 0.184 ms, against 0.208 ms with Kiln.

**Rejected: a rehearsal.** An idle process could process a sample request, so that the code for the
real one is in the caches of the CPU. In an experiment on Graviton3 before these changes, with a
separate script instead of `kiln-bench`, `create` then took 0.152 ms instead of 0.182 ms. After the
changes above, a request causes no page fault before its response, so only the caches would benefit.
Their content is lost as soon as other programs run on the CPU, which is the normal case on a host
with many VMs. The benchmark would improve, but not the latency for users.

**Costs.**

- A `kiln serve` process without a VM has two more open files.
- A JSON object with a repeated field is now refused. The parser previously used the last value.
