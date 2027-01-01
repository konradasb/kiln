# 0235: Pauses that wait for memory

**Context.** Forks, new devices, merges of layers and some snapshots pause the vCPUs, on the control
thread of the VM. This thread also serves the API. KVM on aarch64 cannot interrupt a vCPU that waits
for missing memory. The pause then takes until the memory server responds, up to its time limit of
60 s by default ([0229](0229-memory-server-restarts.md)). In this time, the VM answered neither
`GET` nor a stop.

**Choice.** The API server postpones the request, and repeats it.

- **The pause begins without its operation.** Before an operation that pauses the guest, the server
  calls `Vm::begin_pause`. This interrupts all vCPUs, and returns whether one of them still runs. In
  that case, the server keeps the request and its files, and serves the other clients. It repeats
  the call every 5 ms.
- **The operation remains synchronous.** It starts when all vCPUs have stopped, and its own pause
  then does not wait. No operation needs a second half for the time after the pause, and the VM has
  no new state. It stays `running` until the operation.
- **Only a VM that waits for a memory server is affected.** Without missing memory, `begin_pause`
  does nothing, and the pause works as before, without another change of threads.
- **A pause without an operation ends.** If the operation fails before it pauses the guest, for
  example because of an invalid parameter, `Vm::end_unused_pause` resumes the vCPUs.
- **The removal of a vCPU does not wait either.** The guest can release a vCPU that still waits for
  missing memory. The thread of this vCPU sends an event when it has stopped, and the control thread
  then completes the removal.
- **The request is executed even if its client leaves,** like all other requests. The vCPUs
  therefore never stand still without a request that ends this.

- **A change of the memory of the hypervisor is such an operation while memory is missing.** KVM
  waits for all running vCPUs when a memory slot changes: at the start and the end of the log of
  writes for a snapshot of a running guest or for a reclaim, and for a pmem device. The control
  thread would wait for the vCPUs, these for the pager, and the pager after a loss of the memory for
  the control thread. The vCPUs are therefore paused for the start of the log and for the pmem
  device. The end of the log is postponed until the next pause, or until all memory has arrived.

- **The cancellation of a pause does not wait for a blocked worker.** If the devices do not come to
  rest within 5 s, the snapshot or the fork fails
  ([0072](0072-devices-that-do-not-come-to-rest.md)). A device with several queues can have returned
  some of them already, while the worker of another queue waits for missing memory on behalf of
  another device. The remaining queues have no requests in flight, and arrive as soon as this worker
  runs. Kiln waits 50 ms for them. After that, the device waits like one without host resources
  ([0272](0272-devices-without-host-resources.md)): a new session starts in the attempt after the
  arrival of the queues. In the meantime, the device can be paused and reset.

**Rejected.**

- *A pause that ends with an event.* Each operation would be divided into two parts, with its
  parameters and files in between. Every other operation would have to handle this new state.
- *A helper thread for the pause.* It would own the vCPUs in the meantime, so the control thread
  could neither stop the VM nor read its statistics.
- *A thread for the API.* It would need locks for the state of the VM, and would still wait for them
  during a pause.
- *An error for the request,* so that the client repeats it. Clients would need a new error code,
  and the guest would run between two attempts, so that the next one could wait again.
- *An event of the last vCPU* in place of the check every 5 ms. The time limit would need a timer in
  any case, and the delay is small compared with the wait for a server.

**Limits.** These pauses still block the control thread:

- the pause after an event: a reboot, a crash dump after a panic, the removal of a device that the
  guest has released, and the end of an incremental snapshot whose memory was copied from the
  running guest. They wait up to the time limit of the server;
- the pause at a deadline and at the end of the VM. They wait for at most 5 s. The missing memory
  then counts as lost, and the pager releases it, as after a failure of the server. The vCPUs and
  the devices continue, find the loss, and come to rest. The overlays thus receive all writes of
  the guest, and the VM can be started again.

**Tests.** The tests of the API server repeat requests with a simulated guest: with files, invalid
parameters, a stop in the meantime and a client that leaves. Linux guests are paused and killed
while their memory server is absent.
