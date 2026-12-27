# 0060: Guest identity in forked children

**Context.** Each child of a fork needs a fresh identity: VMGenID, MAC address,
vsock CID, random numbers and metadata. However, the guest keeps running across the fork, and its
drivers have already read most of these values once. The question is therefore what a guest can be
told without the help of any program inside it.

**Choice.**

| | In a child | How the guest learns of it |
|---|---|---|
| VMGenID, VMClock | New | The interrupt from decision [0056](0056-how-a-guest-learns-that-it-is-a-copy.md) |
| Kernel random numbers | New | Linux reseeds on that interrupt |
| vsock CID | New: random, or as requested | Linux rereads it when told that its connections have been reset |
| vsock socket on the host | New, passed as an open file descriptor | Not visible to the guest |
| VM name | New | Not visible to the guest |
| MAC address | **Same as the parent** | The guest cannot be told |
| Metadata | From the request, or inherited from the parent ([0091](0091-metadata.md)) | The guest queries it |

- **Each child of a VM with vsock must get a socket.** A child without one would appear healthy but
  be unreachable, so the fork is refused before any child is created.
- **A restore can also change the CID**, with `overrides.vsock.cid`, by the same mechanism. The CID
  stays the same unless a new one is requested, because snapshots are also used to move a single
  guest.
- **The CID is the only register that may differ** from what the guest saw before. All other
  registers are still compared, and any mismatch is refused.

**Why the MAC address stays.** Linux reads the MAC address when the driver starts and never again:
the change handler in `virtio_net.c` of 6.18 checks the link state and nothing else. That leaves
three alternatives:

- *A new address in the device registers only.* The registers would be wrong until the guest
  reboots. After the reboot, the network configuration of many images, which identifies a NIC by its
  MAC address, would no longer match.
- *A new address on the wire*, which Kiln writes into each frame. This adds a cost to every packet,
  and ARP and DHCP also carry the address in their payloads. Nor does it help: the child still has
  its parent's IP address, so the two cannot share a network anyway.
- *Unplugging the NIC and adding another.* The guest loses its addresses and connections, which is
  exactly what a fork is meant to avoid.

Each child therefore gets its own network, where nothing else uses its MAC or IP
address. Anyone who wants several children on one network has to change the IP address in the guest,
and can change the MAC address at the same time. The guest agent will do both on
request.

**Evidence.** A parent and two children each answer over their own socket. Each child reseeded its
random number generator once; the parent did not. All three return different random bytes, and have
different values in all three VMClock fields that change. Kiln drops packets from any CID other than
the guest's own, so a child that answers has adopted its new CID. The same holds for a restored
guest.

**Known limits.**

- A connection that the guest initiates right after the fork, before it has read its new CID, gets
  no response. Linux gives up on it after two seconds.
- Values that guest programs generated before the fork are identical in all children: keys, session
  tokens, names. Programs can detect from `/dev/vmclock0` that they are running in a copy.
