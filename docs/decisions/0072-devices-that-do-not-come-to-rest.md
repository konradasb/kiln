# 0072: VM survival when a device fails to quiesce

**Context.** Before a VM is snapshotted or forked, its devices complete the guest's outstanding
requests. Kiln waits at most 5 seconds for this. In-flight reads and writes cannot be cancelled,
because the host kernel holds the addresses of guest memory. A flush takes as long as the storage
takes, with no upper bound. In 36 forks on the SATA disk of an Intel Pentium J5040 server, one flush
took 1.8 s. When the 5 seconds expired, Kiln gave up on the VM, so a snapshot could kill a healthy
VM.

**Choice.**

- **The snapshot or fork fails after 5 seconds, and the VM keeps running.** The error is
  `KILN-E0903`, and no snapshot or clone is created.
- **A device stop can be revoked.** Devices that have quiesced start a new session, as after any
  pause. A device that has not quiesced keeps its current session: its worker is told to resume
  starting new requests. The tasks of the session record under a lock whether one of them has ended,
  so the revocation does not wait for the worker, which a synchronous request to slow storage can
  block. If the session has just ended, the queues are still available, and a new session starts as
  soon as all of them have arrived. No request is therefore lost or executed twice, whenever the
  revocation happens.
- **The tasks of a device with several queues end together.** A task without outstanding requests
  keeps its queues until the other tasks have none either. A stop can therefore be revoked for all
  queues of the device or for none.
- **Only a guest reboot still ends in an error.** The next boot cannot be given the disk while
  requests from the previous boot may still write to guest memory.

**Rejected.**

- *A longer deadline, or none.* The guest is stalled for the whole wait. Many network protocols time
  out on an unresponsive machine after a few seconds, and the caller that requested the snapshot
  gets no response in the meantime.
- *Discarding in-flight requests.* The host kernel still writes to guest memory, even after a
  snapshot has already captured it.
- *Completing a flush later,* from a list of pending flushes that is saved with the device. A
  reissued flush is as good as the original, so a fork would not have to wait for the storage at
  all. This is worthwhile but not simple: Linux reports a flush failure only once, so a failure of
  the original flush must not be lost either. Disks with overlays now do this, without such a list
  ([0222](0222-open-flushes-at-rest.md)).

**Evidence.** The tests withhold the responses of a network block device while Linux flushes to it.
A snapshot fails after 5 seconds, the guest responds immediately, its flush succeeds when the
storage responds, and the next snapshot succeeds. Transport-level tests cover revoking a stop before
and just after the device has released the session, and during a reset.
