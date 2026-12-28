# 0248: Queue pairs of vhost-user network cards

**Context.** A [vhost-user network card](0139-vhost-user-devices.md) had one queue pair, so all
vCPUs shared one transmit queue and its lock. The driver of a card with several pairs selects their
number with a command in a control queue. vhost-user has no request for such commands, and the back
ends for networks expect that the front end executes them. In the protocol, the front end enables
each queue with `SET_VRING_ENABLE`.

**Choice.** Kiln serves the control queue, and the back end only the queue pairs.

- **`queues` counts the queues of the back end**, two for each pair. Cloud Hypervisor counts the
  same way. The default is one pair, whose card has no control queue and is identical to that of
  earlier releases.
- **Kiln offers `VIRTIO_NET_F_CTRL_VQ` and `VIRTIO_NET_F_MQ`** for more than one pair. The only
  command is the selection of the pairs. All others fail, as with Kiln's own network cards, which
  share the code (`network_queues.rs` in `kiln-virtio`).
- **A back end without `VIRTIO_NET_F_MQ` is accepted** if it reports enough queues. It needs no
  code for the selection. A back end with this feature may report pairs instead of queues, as DPDK
  does, so Kiln expects only the number of pairs from it. The back end receives the feature in
  `SET_FEATURES`, because DPDK otherwise serves only the first pair.
- **All queues of the driver are started, and those of the selected pairs are enabled.** A selection
  then needs one message for each changed queue. The response reaches the driver after the back end
  has executed the messages.
- **The driver does not wait for a lost back end.** Linux waits for the response of a command while
  it holds the lock of its network configuration. Kiln therefore stores the selection and responds
  immediately, and the next back end starts with the selected pairs.
- **Snapshots contain the selected number** in the same format as for Kiln's own cards.

**Rejected.**

- *`queues` as the number of pairs, as in `[[networks]]`.* The field already counts single queues
  for all device types, and its default of 2 for a network card would become 1.
- *The control queue in the back end.* DPDK, Open vSwitch and passt do not serve one over
  vhost-user.
- *A required `VIRTIO_NET_F_MQ`, as in QEMU.* It would exclude back ends that serve each pair
  independently.

**Limits.** The other commands of the control queue, such as filters for MAC addresses and VLANs,
the offloads of the guest and receive-side scaling, are not offered.
