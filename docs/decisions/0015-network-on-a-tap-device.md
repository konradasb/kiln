# 0015: Tap device networking

**Context.** Guests need a network card backed by a tap device, with offloads, mergeable buffers
and a single queue pair.

**Choice.**

- One task on a worker serves both queues, using non-blocking `readv` and `writev`. A tap device
  always accepts or drops a frame immediately, so io_uring would add nothing until frames are sent
  in batches, which needs a benchmark.
- A frame is read directly into as many descriptor chains as it needs. If too few chains are
  available, the tail of the frame goes into a Kiln-owned buffer, and the frame waits for more
  chains. With mergeable buffers, Firecracker reads a frame only when the available chains have room
  for one of maximum size. Cloud Hypervisor puts each frame into one chain. A driver that never
  supplies enough chains for a frame, without filling its queue, receives no more frames, as with
  vhost-net.
- Chains taken for frames that did not arrive are returned when the device stops, so the queue
  position is still the only state to save. Frames still waiting in Kiln at that point are lost, as
  frames may be on any network.
- The driver selects the offloads, and the tap device is configured with them at each start. UDP
  segmentation is offered if the host supports it (Linux 6.2).
- The header of an outgoing frame is passed through unmodified. The kernel validates it and is its
  only consumer.
- `Tap::open` rejects a device that does not exist. The kernel would otherwise create one with
  nothing at its other end. Device creation is the job of `kiln run --net`.
- The MTU is advertised to the guest if the configuration specifies one.

**Unsafe code.** Lists of guest buffers for system calls are in `kiln_memory::IoBuffers`, which
disks also use. The crate `kiln-tap` contains the ioctls.

**Open.** Multiple queues, macvtap, vhost and limits follow later.
