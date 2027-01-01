# 0073: Guest tests on GitHub-hosted runners

**Context.** The lab has one x86-64 host, with an Intel processor. Most of the servers that Kiln
targets have AMD processors, and Kiln covered these only with unit tests against fake hosts.
GitHub's hosted runners are virtual machines with a working `/dev/kvm`, on either Intel or AMD
processors.

**Choice.**

- **Same tests, built once.** `cargo xtask build --tests` builds what `cargo xtask test` runs.
  The workflow [kvm.yaml](../../.github/workflows/kvm.yaml) packages the build with the guest, and
  four machines each run the whole suite with the same script as the lab host. No test is left out.
- **Four machines, because the processor cannot be chosen.** Each run reports its processor. If
  either vendor is missing from the four, the workflow warns. For a release tag, it fails.
- **Triggers: each night, on release tags and on demand.** The lab host still runs everything before
  each commit. While the repository was private and its CI minutes were limited, a night without new
  commits had no run.
- **Cached guest kernel.** It takes ten minutes to build and seldom changes.
- **No benchmarks.** These machines are themselves virtual, and they are shared with other users.

A snapshot from an older release was taken on one processor model, and other processors may lack
features that were advertised to its guest. The test accepts a refusal as correct only on a
different processor model.

**Findings of the first runs on AMD processors,** all with KVM from Linux 7.0:

- **A vCPU restarted after a crash could fault indefinitely.** A guest that crashed before enabling
  paging, and was then restarted, hung: it took a million page faults in six seconds, of which KVM
  fixed two. The guest makes progress if CR3 is changed for a moment, so Kiln now does that whenever
  it sets a vCPU's state. The likely cause is that KVM clears its control block when a guest shuts
  down this way, including the address of the page tables for guest memory, and sets that address
  again only when the guest's paging changes. This was not traced in the kernel.
- **Linux reported the time stamp counter as misconfigured,** because a bit that firmware normally
  sets was not set.

**Findings on slow machines,** with processors from either vendor:

- **A connection to a restored guest could close without a reply.** The guest's device allocated
  host ports from the first one again, so a late packet from the saved guest hit the new connection.
  Port allocation now starts at a random port.
- **Four tests depended on the speed of the host.**

**Rejected.**

- *A self-hosted runner on the lab host.* The host has other services, and a runner would execute
  code from every pull request there.
- *A run on every push.* It would use four times as many minutes as all other checks, to cover
  processors on which little changes from one commit to the next.

**Limits.** Nested virtualisation hides some of the hardware's behaviour. Performance on AMD
processors will remain unknown until there is an AMD host.
