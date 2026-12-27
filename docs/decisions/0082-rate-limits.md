# 0082: Rate limits

**Context.** A host that runs untrusted guests has to stop any one of them from saturating a disk or
a network. Firecracker has token buckets for disks, network devices and the serial port, with a
timer for each device. Cloud Hypervisor has the same, plus groups shared by queues and disks.

**Choice.**

- **A limiter stores the time up to which all usage is paid for,** not tokens. Each operation
  advances that time by its size divided by the rate. The next operation may begin once that time
  has been reached, or one burst earlier. Each rate therefore needs only one number and no refill,
  and an operation of any size needs no special case. The size of a frame from the host is unknown
  until the frame is received, and this limiter never needs it in advance.
- **That number is atomic.** Devices in a group need no lock and no dedicated thread, whichever
  workers serve them.
- **No timer.** A task reports the time until which it is paused, and the event loop waits no longer
  than that. This avoids a file descriptor and two system calls for each pause.
- **Excess work stays where it is:** requests in the guest's queue, and frames in the tap device.
  Nothing queues inside Kiln, so a VM can be paused, snapshotted and forked immediately, however
  strict its limits are.
- **One limit for each direction of a network, one for a disk, and groups for all of them.** A group
  counts both directions together. A device obeys both its own limit and its group's limit.
- **The minimum burst is 5 ms worth of the rate.** Thread wake-ups are not accurate to the
  microsecond, and without a burst a thread would lose a little of the rate on each pause.
- **The console drops its oldest output,** as it does when nobody reads it. Firecracker drops the
  newest instead, but a guest's last messages matter most. A VM's final output is not limited.
- **No one-time burst,** which Firecracker and Cloud Hypervisor offer for a fast boot. It is a
  second number to explain for each rate, and changing the limit of a running VM achieves the same
  and more.
- **Each clone from a fork has its own limits,** identical to its parent's, and so does a restored
  VM. A restore can give a VM different limits, since the guest does not see them.

**Cost when disabled.** Two numbers are read before and after each request or frame, or four in a
group. The clock is not read.

The first version cost more. Compared with the build before this change, on an Intel Pentium J5040
server (30 runs of each, interleaved), guest-to-host TCP throughput went from 13.59 to 13.48 Gbit/s.
The 95% interval of that difference is 0.01 to 0.20, and an earlier series gave the same result, so
it is probably real. Host-to-guest TCP, request/response tests and disks showed no distinguishable
difference. Kiln had also gained a balloon by then.

**Instructions for each wake-up.** For one TCP round trip, that build executes 4,290 instructions in
user space, and the build of 24 December 2026 executed 4,903 (medians of 6 runs of 3 s, counted with
`perf stat`). An earlier series measured 0.8 µs more for a round trip than with that build (58.88
against 58.09 µs, 30 runs of each). The increase was spread over the rate limits, the event loop and
the accesses to guest memory. The code for a limit is now separate from the check for one, and the
event loop looks for commands and stopped tasks only if there can be any. A round trip now takes
3,919 instructions.

| 24 December 2026, the J5040 server, 30 runs each, interleaved | Without limits | First version | Current version |
|---|---:|---:|---:|
| TCP, guest to host, Gbit/s | 13.49 [13.29, 13.56] | 13.47 [13.37, 13.55] | 13.53 [13.39, 13.60] |
| TCP, host to guest, Gbit/s | 22.05 [21.38, 22.53] | 22.47 [22.08, 22.91] | 22.52 [22.03, 22.76] |
| TCP request and response, µs | 58.05 [57.76, 58.36] | 58.40 [58.19, 58.54] | 58.13 [57.91, 58.33] |

The current version is not distinguishable from the build without limits in any of the three. The
lower throughput from guest to host did not recur in this series, not even with the first version,
so its cause remains unknown.

**The snapshot format is now 2,** because the spec has new fields.

**Changing limits** (added with `PATCH /v1/vms/{vm}`). A new limit discards the usage accumulated
under the old one, since a debt incurred at one byte per second could last for years. The device's
task is woken, so that any pause ends immediately. To support this, every device has a limiter,
including devices without a limit, and reads two numbers for each request instead of checking an
empty list.
