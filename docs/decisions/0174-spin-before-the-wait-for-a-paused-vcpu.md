# 0174: Spin before the wait for a paused vCPU

**Context.** On a c7g.metal host (Graviton3), the API request `pause` took 0.139 ms with Kiln and
0.119 ms with Firecracker 1.19.0 (medians of 30 interleaved runs). The control thread signals the
vCPU thread, and then slept until the response. The response had to wake the thread, which takes
longer on an idle CPU than the exit of the vCPU.

**Choice.** The control thread first polls for the response for up to 50 µs, and then sleeps as
before. The limit applies to each vCPU, and only to a pause.

Two smaller changes shorten every API request:

- The server compares the method of a route before its path.
- It copies received bytes as a block instead of one by one.

**Evidence.** Kiln on an Intel Pentium J5040 server (Linux 6.12), a running guest with 1 vCPU, one
connection for each request. Medians in µs with 95% intervals. In the first two columns, the client
waited 10 ms between requests (700 interleaved runs). In the last two, it did not wait (4,000 runs):

| | `pause`, idle | `resume`, idle | `pause` | `resume` |
|---|---:|---:|---:|---:|
| Before | 306.9 (300.4 to 313.3) | 194.4 (191.7 to 197.4) | 123.6 (123.3 to 124.0) | 98.0 (97.9 to 98.2) |
| Shorter requests | 299.4 (295.6 to 306.6) | 168.7 (157.3 to 171.9) | 116.8 (116.5 to 117.0) | 91.1 (90.9 to 91.2) |
| With the poll as well | 277.7 (271.3 to 285.2) | 155.7 (149.3 to 169.6) | 108.6 (108.3 to 109.0) | 91.8 (91.7 to 92.0) |

**Cost.** If the control thread and the vCPU share a single CPU, the poll delays the vCPU: `pause`
took 254.6 instead of 239.1 µs (700 runs, overlapping intervals).

**Rejected.**

- *`sched_yield` in the loop.* It would remove this cost, but the filter of the control thread would
  have to permit another system call.
- *A build of the API and JSON code for speed instead of size.* It shortened a request by another 7
  to 8 µs, but the program grew from 7.9 to 9.1 MB.
- *Program pages that stay mapped.* Kiln unmaps its program 2 s after the start of a VM
  ([0095](0095-work-deferred-until-after-the-create-response.md)). The next request causes 42 page
  faults: on the c7g.metal host, a `pause` 3 s after the boot took 0.31 ms, and 0.17 ms after 0.5 s
  (medians of 10 runs). The host can reclaim unmapped pages more easily, which counts more for an
  idle VM.
