# 0177: Announcement of migrated guests

**Context.** A switch or a Linux bridge learns from the source addresses of frames which port leads
to a machine. After a migration, it forwards the frames for the guest to the old host until the
guest sends a frame. A server that only waits for requests does not send any.

QEMU sends RARP frames from the device after a migration. With `VIRTIO_NET_F_GUEST_ANNOUNCE`, it
also asks the driver, which then sends ARP and neighbour advertisements for all its IP addresses.
Cloud Hypervisor 55.0 does both, including after a restore. Firecracker 1.19.0 has no migration.

**Choice.** The network device at the destination sends RARP broadcast frames with the MAC address
of the guest to its tap device.

- **RARP needs no IP address**, which Kiln does not know if the guest uses DHCP. The IP addresses
  keep their MAC address, so ARP caches stay correct, and only the switches must learn.
- **There are five frames**, the first directly after the resume and the others after 50, 150, 350
  and 750 ms. Broadcast frames can be lost, and nothing confirms them.
- **The task of the first queue pair sends them.** This also works while vhost-net serves the pair,
  because the task then waits for events. The egress filter and the rate limits do not apply,
  because the frame is not from the guest.
- **A paused guest is announced when it resumes.**
- **passt gets no announcement**, because it serves only this VM.

A test with a silent guest and two tap devices on a bridge shows the effect: the forwarding table
changes to the new tap device. Without the announcement, it still has the old one after 5 s.

**Alternatives.**

- *`VIRTIO_NET_F_GUEST_ANNOUNCE`.* The driver would also announce other MAC addresses of the guest,
  such as those of its bridges and VLANs. The feature requires a control queue, which Kiln offers
  only with several queue pairs. Every guest would initialise one more queue at boot, for an event
  that most never see. The feature can be added later for new VMs.
- *An announcement after every restore.* VMs restored from the same snapshot have the same MAC
  address, so an announcement would redirect the frames of one of them to another.
