# 0068: Deferral of the macOS backend

**Context.** The plan was to add aarch64 support and then a backend on Hypervisor.framework.
That changed on 22 December 2026.

**Choice.** The macOS backend is deferred, and Kiln supports aarch64 on Linux only. The reasons:

- **Kiln's advantages over the alternatives depend on Linux:** copy-on-write forks, userfaultfd,
  io_uring, vhost, namespaces, seccomp, cgroups, Landlock, VFIO and KVM's dirty log. A native macOS
  backend would have none of these and would be a weaker Kiln.
- **It costs 4,000 to 9,000 lines, including new `unsafe` code,** and adds a second host system to
  maintain indefinitely.
- **It does not serve Kiln's target users.** The evaluation says that developers on laptops are well
  served by other tools, and that Kiln is for people who build platforms.
- **Prior work on macOS gave up Kiln's core features.** [Encore][encore] built on Apple's
  higher-level Virtualization.framework, wrote no backend for Hypervisor.framework, and has neither
  snapshot restore nor tap devices on macOS. Its backend on Linux is still Firecracker.

**Consequences.**

- The hypervisor stays behind a trait. aarch64 needs the trait too, and it keeps a macOS backend
  possible.
- No code is written to support macOS as a host. Whatever builds on macOS today, such as the SDK and
  the tests that do not need KVM, must continue to build, because Kiln is developed on a Mac.
- Instead, the user's Mac is an aarch64 test host, running KVM in a Linux VM. Apple offers nested
  virtualization from the M3 onwards. A test on 24 December 2026 ran a vCPU with KVM in a Linux
  7.3.11 VM on the M4. GICv3, `irqfd` and `ioeventfd` are available. An exit takes
  about 33 µs there, so the host is for functional tests and not for benchmarks.

**Update of 30 December 2026.** [0261](0261-hypervisor-independent-core.md) replaces this decision.
Kiln gets a backend for Hypervisor.framework.

[encore]: https://encore.dev/blog/firecracker-apple-silicon
