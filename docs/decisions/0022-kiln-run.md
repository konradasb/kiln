# 0022: The `kiln run` command

**Context.** A single command has to boot a VM from flags, a spec file or both. It is the first
thing anyone tries.

**Choice.**

- **Every flag is a spec field.** Flags are applied to the document parsed from the file, and the
  result is parsed again as a whole. Flags and files therefore have the same rules, errors and
  defaults, and `--set` reaches every field that will ever be added.
- A value that parses as JSON is treated as JSON; any other value is treated as a string. A VM named
  `123` therefore needs `--set 'name="123"'`, but `rootfs.ext4` needs no quoting.
- **Ctrl-] stops the VM.** Every other key goes to the guest, because Ctrl-C is the most frequently
  pressed key in a shell. A single key is easier to remember than a sequence, and it is telnet's
  escape key. If the input is not a terminal, there is no escape key.
- The terminal's file descriptors are never made non-blocking, because the user's shell shares them.
  The terminal modes are also restored after SIGINT, SIGTERM, SIGHUP and SIGQUIT, which the main
  thread reads from a file descriptor instead of handling.
- **These signals shut the guest down first** since [0103](0103-graceful-shutdown-on-signals.md).
- **The exit code reports how the VM ended:** 0 if the guest or the user ended it, 10 if the guest
  crashed. Since [0104](0104-guest-panic-reports.md), a kernel panic counts as a crash.
- The main thread also has a system call filter, installed before the guest runs. It shares its
  memory with the threads that are exposed to the guest.
- The tap device must already exist. Creating one requires privileges that Kiln should not need, and
  automatic networking follows later.

**Open.** `kiln run` supports only x86-64 until an arm64 machine is available.
