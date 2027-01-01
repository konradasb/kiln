# 0272: Devices without host resources

**Context.** After a pause, a snapshot, a restore or a fork, each virtio device starts a new session
in its worker threads ([0009](0009-state-and-queue-ownership.md)). The session needs resources of
the host:

- entries of an epoll instance (`ENOSPC` above `fs.epoll.max_user_watches`, which the processes of a
  user share, and `ENOMEM`);
- duplicates of file descriptors, for a disk with an io_uring or an overlay (`EMFILE`, `ENFILE`);
- interrupt events, for a vhost-user device.

If a resource was missing, the device lost its queues and set `DEVICE_NEEDS_RESET`. Linux does not
reset most devices by itself, so the guest lost its disk or network until a reboot, although the
shortage may have lasted less than a second.

**Choice.** The device waits, and starts as soon as the resource is back.

- **A session starts completely or not at all.** `Device::start` returns an error, and the device is
  then as before. All tasks of a session register their event sources before the first one runs. A
  failed attempt has therefore not taken any request.
- **The front end keeps the position of each queue.** It is at rest in the registers, as during a
  pause. A waiting device can be paused, saved and reset without a session.
- **Notifications are not lost.** The doorbells stay connected to the events of the queues, and a
  resumed session also checks each queue once without a notification.
- **The control thread repeats the attempt every second,** until the session starts. vCPU threads
  and workers could not: their system call filters forbid some of the calls.
- **Only a shortage leads to a wait:** `ENOMEM`, `ENOSPC`, `EAGAIN`, `EMFILE`, `ENFILE` and
  `ENOBUFS`. After any other error, the device still needs a reset, because a repetition would fail
  in the same way.
- **The log contains one error at the start of the wait,** which names the device and the cause, and
  one message at its end.

A device whose workers return their queues late after a cancelled pause waits in the same way
([0235](0235-pauses-that-wait-for-memory.md)).

For the guest, the device is slow. Linux waits without a limit for a virtio disk, and reports tasks
that are blocked for 120 s in its log.

**Rejected.**

- **Resources that exist for the lifetime of the device.** A session ends its event sources so that
  no worker uses a queue after the pause. Permanent sources would need a second mechanism for this
  guarantee, and a forked child must create its own epoll instances in any case.
- **A failure of the resume.** The client would have to repeat the request. A snapshot or a fork
  would leave the VM paused, including all devices that have their resources.
- **A reserve of file descriptors.** It does not help against the limits that all processes of a user
  or of the host share.
