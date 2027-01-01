# kiln-tap

Tap devices of the host.

**Used by** `kiln-net`, `kiln-host-network`, `kiln-sdk` · **Linux only** · **`unsafe`** in
`tap/requests.rs`, for ioctls

## The problem

The network card of a VM is connected to a tap device of the host. Opening one takes several system
calls, and two properties of the kernel make a simple implementation unreliable:

- **A device seems to be in use although its VM has closed it.** In a loop that closed and reopened
  a device beside a thread that started programs or forked, 33% to 60% of the attempts failed, for
  up to 7.7 ms. With the wait in `Tap::open`, all of 12,263 attempts succeeded.
- **Opening a missing device creates it.** A misspelt name then gives a guest a card that is
  connected to nothing.

The crate is separate from the network device because clients of Kiln open tap devices too. The
process of a VM can open no files, so the client that forks a VM opens the tap devices of the
children and passes them on. The Rust SDK can do that without a dependency on the device model.

## Background: tap devices

**A tap device** is a network interface of the host whose cable ends in a process. A frame that the
host sends to the interface is read by the process from a file, and a frame that the process writes
to the file arrives at the host as if from the network. Bridges, routes and firewall rules treat a
tap device like any other interface.

**Attaching a file.** A process opens `/dev/net/tun` and attaches the file to a device with the
ioctl `TUNSETIFF`. If there is no device of that name, the kernel creates one, which requires
`CAP_NET_ADMIN`. Such a device exists until its file is closed. A device that an administrator
created with `ip tuntap add` persists, and its owner can attach to it without privileges.

**The virtio header.** With `IFF_VNET_HDR`, a header of 12 bytes precedes each frame. It says which
checksum is missing and into which segments a large packet has to be split. The guest's driver uses
the same header, so a VMM can pass frames on without a change.

**Offloads.** With `TUNSETOFFLOAD`, the process tells the kernel which unfinished packets it
accepts. The kernel completes all others before the process reads them.

**Several queues.** A device with the flag `multi_queue` accepts several files, and distributes the
frames for the process among them. The ioctl `TUNSETQUEUE` detaches a file, which then receives no
frames, and attaches it again. Such a device can also be attached to several processes. The kernel
does not report this as an error.

## How it works

| Function | Purpose |
|---|---|
| `Tap::open` | Opens an existing device by name, and waits while a new process still holds it |
| `Tap::create` | Creates a device that lasts until its file is closed, for a network that Kiln makes |
| `Tap::from_passed` | Accepts a file that another program opened, after a check of its flags |
| `Tap::from_files` | Accepts the files that another process opened with this crate |
| `Tap::activate_queues` | Selects the number of queues that receive frames |

```mermaid
flowchart LR
    N[name] --> C{valid?}
    C -- no --> X1[InvalidName]
    C -- yes --> E{exists?}
    E -- no --> X2[NotFound]
    E -- yes --> A[TUNSETIFF]
    A -- busy --> W{500 ms over?}
    W -- no, after 1 ms --> E
    W -- yes --> X3[InUse]
    A -- attached --> H[header size, MTU, offloads] --> T[Tap]
```

Every `Tap` is in non-blocking mode, because one thread serves several devices. The MTU is read once
and does not follow later changes. UDP segmentation offload needs Linux 6.2, so the crate asks the
kernel for it and reports the answer.

## How it fails

- **The previous process still holds the device** (KILN-E0405). The kernel closes the files of a
  killed process one after another, at the end of its exit. A new process also has copies of all
  open files of its parent until it closes them or calls `exec`. If a VM process starts a program
  and closes its tap device at the same moment, the copy keeps the device in use. `Tap::open`
  therefore waits for up to 500 ms, as for disk images. If another VM uses the device, it fails
  after that time.
- **The device does not exist** (KILN-E0404). `Tap::open` checks first and refuses. A device that is
  removed between the check and `TUNSETIFF` is created again if the process has the privilege.
- **Another process uses a device with several queues** (KILN-E0405). The kernel would divide the
  frames between both. `Tap::open` therefore reads the number of attached queues with
  `ETHTOOL_GCHANNELS`, before and after it opens the device. Before Linux 6.10, the kernel does not
  report this number for tap devices. `Tap::open` then reads the state of the link with
  `ETHTOOL_GLINK` instead, because a device that is up has a link only while a file is attached. If
  the device is down, or if two processes open it at the same time, the other user stays undetected.
- **The device has one queue, but the card has several** (KILN-E0406). The device was created
  without `multi_queue`. Before Linux 6.10, the kernel does not report this flag. `Tap::open` then
  tries both kinds, because the kernel refuses to attach a file with another flag than the device
  has.
- **The name is taken.** `Tap::create` passes `IFF_TUN_EXCL`, so that the kernel refuses instead of
  opening the existing device.
- **The device is in another network namespace.** The name is then not found. A passed file still
  works, but the kernel does not report the MTU of its device. The crate logs a warning and assumes
  1500 bytes. An interface of this namespace can have the same name, so the crate compares the MAC
  addresses before it reads the MTU by name.
- **The device is removed or disabled while a VM uses it.** Each read or write then fails. The
  first failure leads to a warning in the log, and the VM continues without the network.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Missing tap device | refused | created, if privileged | created |
| Tap device in use | waits for up to 500 ms | fails | fails |
| Accepts an open tap device | yes | no | yes |
| Several queues per device | yes | no | yes |
| Sets addresses and the state of the interface | in `kiln-host-network`, for its own devices | no | yes |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the public API |
| `tap.rs` | `Tap` and its errors |
| `tap/requests.rs`, `tap/flags.rs` | the ioctls, and their flags |

## Tests

```bash
cargo test -p kiln-tap     # on Linux
```

- Unit tests need no privileges. They cover names, foreign files and the layout of the requests.
- The feature `socket` replaces the device by datagram sockets, one for each queue, for the tests of
  other crates and the fuzz target `network`.
- Tests with real devices are in `crates/kiln-vmm/tests/linux_guests/network.rs`: a device that a
  new process holds, and a name that is taken. `multiqueue_network.rs` tests devices with several
  queues.

## Design decisions

- [0015](../../docs/decisions/0015-network-on-a-tap-device.md): a tap device as the backend
- [0093](../../docs/decisions/0093-file-descriptors-in-place-of-paths.md): tap devices opened by
  another process
