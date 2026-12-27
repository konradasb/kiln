# kiln-identity

VM identity: `VMClock` and VM generation ID, which tell a guest that it is a clone.

**Used by** `kiln-vmm` · **Linux only** · **No `unsafe`**

## The problem

Two VMs restored from one snapshot start with identical memory. This includes the state of the
kernel's random number generator. Without a countermeasure, both guests then generate the same
session tokens and the same TLS keys. The same applies to a VM and its live fork.

The guest cannot notice this itself, because nothing in its memory differs. The VMM has to tell it.

## Background: the two devices

**VM generation ID (`VMGenID`)** is a value of 16 bytes in guest memory, and an interrupt. The VMM
changes the value when it clones the VM, and sends the interrupt. Linux has a driver since version
5.18. It mixes the value into the random number generator of the kernel, which then logs
`crng reseeded due to virtual machine fork`.

**`VMClock`** is a page with a similar counter that programs can map (`/dev/vmclock0`). A program
with its own random number generator, such as a TLS library, compares the counter before it uses the
generator. Linux has a driver since version 6.13. The page can also provide the time, which Kiln
does not use, because Linux gets the time from KVM.

**ACPI** tells the guest the addresses of both, and which interrupt they use. `kiln-acpi` describes
them.

## How it works

Every VM receives a new identity when its machine is created, whether by a boot, a restore or a
fork. The identity consists of 40 random bytes in two dedicated pages:

```text
guest address
0xfeb0_0000  ┌──────────────────────────────┐
             │ VMClock: sequence number,    │  programs in the guest
             │ disruption marker, counter   │  can map this page
0xfeb0_1000  ├──────────────────────────────┤
             │ VM generation ID (16 bytes)  │  only for the guest's kernel
             └──────────────────────────────┘
```

- **The pages are not guest RAM.** They are a separate, read-only memory region. A lazy restore can
  replace them without loading the surrounding memory from the snapshot, incremental snapshots do
  not contain them, and the guest cannot modify them.
- **The identity is not in the snapshot.** Two VMs cannot share an identity by mistake.
- **The values are random**, not increments of the previous ones. Two clones of one snapshot
  therefore also differ from each other, and not only from the original.
- **The generation ID has its own page**, because programs must not see the seed of the kernel's
  generator. For the same reason, the ID never appears in a log.
- **The interrupt is sent immediately before the guest first runs.** A clone that is restored,
  not started and saved again is notified only once.

A pause or a reboot of the guest does not change the identity.

## How it fails

- **The guest has no driver.** It ignores the devices. Its random numbers repeat after a restore
  until the kernel next reseeds its generator.
- **A short window remains.** Linux reseeds when it handles the interrupt. Code that runs before
  that can still receive the same random numbers as another clone. Only the guest's kernel can close
  this gap.
- **A program caches random numbers** and does not check `VMClock`. The program repeats them. The
  host cannot prevent this.
- **The pages cannot be created or mapped.** The VM is not created.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| VM generation ID | yes | yes | yes |
| `VMClock` | yes | yes | no |
| New `VMClock` values | random | previous value plus 1 | – |

With increments, two VMs restored from one snapshot have the same new counter. Each differs from the
original, but not from the other.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `IdentitySeed` and `Identity`, which maps the pages |
| `clock_page.rs` | the layout of the `VMClock` page |

`crates/kiln-vmm/src/machine/empty_vm.rs` creates the seed.

## Tests

```bash
cargo test -p kiln-identity    # on Linux
```

The unit tests compare the layout with the header of the Linux kernel.
`crates/kiln-vmm/tests/linux_guests/identity.rs` restores two clones of a Linux guest. Both must
reseed exactly once, and return random bytes that differ from each other and from the original.

## Design decisions

- [0056](../../docs/decisions/0056-how-a-guest-learns-that-it-is-a-copy.md): both devices, and
  random values
