# 0011: vCPU interruption with a blocked signal

**Context.** Pausing a VM requires each vCPU thread to leave the guest immediately. A signal does
this, but one that arrives just before the thread enters the guest is handled too early and is lost.

**Options.**

1. Set `immediate_exit` in the memory that KVM shares with the vCPU, then send the signal.
   Firecracker does this from the signal handler.
2. Resend the signal until the thread responds. Cloud Hypervisor does this every 10 ms, so a lost
   signal costs that much.
3. Block the signal in the thread, and let KVM unblock it while the guest runs
   (`KVM_SET_SIGNAL_MASK`).

**Choice.** 3. A signal that arrives too early stays pending and makes the next guest entry return
immediately. This needs no signal handler, no thread-local variable and no memory written by two
threads, which Rust cannot express soundly.

**Cost.** KVM changes the thread's signal mask twice for each return to Kiln. On an Intel Pentium
J5040 server, a port access takes 3.00 µs instead of 2.88 µs (medians of 7 runs of a million
accesses each). Doorbells and interrupts do not return to Kiln, so a running guest pays almost none
of this cost. Resuming and pausing two vCPUs takes 75 µs.
