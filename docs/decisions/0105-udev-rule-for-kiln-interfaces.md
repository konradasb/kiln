# 0105: udev rule and single queues for Kiln's interfaces

**Context.** `kiln fork --count 10` takes 39 ms for a VM without a network, and 160 ms for a VM
with a network that Kiln created. A network takes 4 to 7 ms to create, and
[decision 0067](0067-who-makes-what-a-child-has.md) suggested creating several at the same time.

**Findings** on an Intel Pentium J5040 server (4 CPUs, Debian 13, release build, `kiln` on 3 CPUs,
by a script):

- **Threads do not help.** Ten networks take 70 ms with one thread, and 70 to 77 ms with 2 to 10
  threads (8 rounds each). The kernel changes interfaces under one global lock.
- **The rest is the host's reaction to new interfaces.** For each `kilnN`, udev runs
  `systemd-sysctl` and `ifupdown-hotplug`. systemd, systemd-networkd and systemd-resolved handle the
  interface as well. In a system-wide profile, these programs used more CPU time than Kiln and its
  guests, and the clones waited for the CPU.

**Choice.**

- **A udev rule.** The deb and rpm packages install `/usr/lib/udev/rules.d/10-kiln.rules`. For
  interfaces named `kilnN`, udev runs no programs, and systemd creates no device units. The
  operations guide gives the rule to users of the archive.
- **One queue per direction** for both interfaces of a network. By default, Linux creates one per
  CPU of the host, uses only the first, and announces each. On a host with 4 CPUs, a single queue
  reduces the events per network from 18 to 6.

**Measured** in 30 interleaved rounds, for ten clones with a network each:

| Queues per direction | Rule | Median | 95% interval of the median |
|---|---|---:|---:|
| 4 | no | 161 ms | 156 to 166 ms |
| 1 | no | 154 ms | 152 to 157 ms |
| 4 | yes | 133 ms | 126 to 137 ms |
| 1 | yes | 118 ms | 112 to 123 ms |

Without the rule, the effect of a single queue is within the noise. Another series of 30 rounds,
with 4 queues, compared the two parts of the rule:

| Rule | Median | 95% interval of the median |
|---|---:|---:|
| none | 160 ms | 154 to 165 ms |
| only `ENV{SYSTEMD_READY}="0"`, for no device units | 147 ms | 138 to 153 ms |
| only `RUN{builtin}:="net_id"`, for no programs | 144 ms | 137 to 148 ms |
| both | 135 ms | 127 to 139 ms |

udev ignores an empty `RUN:=""`, although it is the obvious way to clear the list. The rule
therefore names a function that is built into udev and has no effect on these interfaces.

**Consequence.** `systemd-sysctl` no longer applies settings to these interfaces that name them, or
that match them by a pattern such as `net.ipv4.conf.*.rp_filter`. New interfaces take their settings
from `net.ipv4.conf.default`, which such a pattern also sets at boot.

**Known limit.** Networks still account for most of the time. The kernel needs 4 to 7 ms for each,
and services such as systemd-networkd continue to follow every interface.

**Rejected.**

- *No IPv6 on the interfaces.* Without the rule, the time does not change measurably. The
  combination with the rule was not measured.
- *A shared namespace between the host and all VMs.* The host would see one interface instead of one
  per VM. Every packet would pass one more interface, and VMs would depend on each other.
- *Networks prepared ahead of time.* Kiln has no daemon that could keep them. A program that uses
  the SDK can create them in advance.
