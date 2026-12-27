# 0043: In-place machine reset

**Context.** A stopped VM can be started again with the same spec, and a guest that reboots should
be able to carry on. By then, no thread of the process can open a file or start a thread
(decision 0023), so Kiln cannot create a new machine. Firecracker supports neither. Cloud
Hypervisor creates a new machine in the same process, and its seccomp filter has to allow for that.

**Choice.** The machine is reset in place, using its existing files and threads.

- **vCPUs.** Each vCPU thread reads the complete state of its vCPU before the guest runs, and
  writes it back on reset. No register change made by the guest survives. An explicit list of state
  to reset would have to grow with every new processor.
- **Devices.** A virtio device completes the guest's outstanding requests and then gets a new
  transport. The I/O APIC and serial port registers are reset to their initial values. A device
  that does not finish within five seconds terminates the VM permanently.
- **Memory.** All guest memory is returned to the host. A stopped VM therefore uses almost none,
  and the next guest finds it zeroed.
- **Kernel.** The thread that first loaded the kernel loads it again, and keeps the files open. If
  a file has been replaced by another of the same name, only a new VM picks up the replacement.
- **`lifecycle.on_reboot`** is `stop` or `restart`. With `stop`, the default, a guest that panics
  during boot does not loop indefinitely. A triple fault counts as a crash in either case.
- **Clients** remain attached to the console when a guest reboots, and receive the `rebooted`
  event. They are disconnected when the VM stops.
- **A stopped VM keeps its disks and taps**, so no other VM can use them until it is deleted. The
  stopped VM could not reopen them.
- A process that exits with its VM (`on_stop = "exit"`) resets nothing.
- For a background VM, `kiln start` still creates a new process from the recorded spec. The guest
  may have compromised the old process, and a new one costs 8 ms.

**Cost.** The seccomp filter of a vCPU thread allows it to read and write that vCPU's registers. The
filter of the control thread allows it to create events and to remove a device's registers from the
guest. None of these permissions reaches the host. The thread that loads the kernel stays alive,
which costs about 30 KiB more per VM. The first start spends about 0.1 ms on the vCPU threads, in
parallel with other work. A restart takes about 15 ms, because the guest waits for its entire
kernel to be loaded.
