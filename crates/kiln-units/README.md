# kiln-units

Newtypes for guest addresses, sizes and other quantities.

**Used by** most crates of Kiln · **Any operating system** · **No `unsafe`**

## The problem

A VMM calculates with many integers of different meanings: guest addresses, host addresses, sizes in
bytes, sizes in MiB. A mix-up compiles without a warning, and results in access to the wrong memory.

Many of these integers also come from the guest or an API client. A guest can choose an address and
a length whose sum exceeds 64 bits. If the sum wraps around to a small number, a range check
succeeds although it should fail.

## How it works

Each quantity is a separate type. The compiler rejects an addition of two addresses, or a size where
an address belongs.

| Type | Quantity | Text representation |
|---|---|---|
| `GuestAddress` | guest physical address | `0xfeb00000` |
| `ByteSize` | size in bytes | `512MiB` |
| `MacAddress` | unicast MAC address | `02:00:00:00:00:01` |
| `PciAddress` | address of a PCI device of the host | `0000:01:00.0` |
| `HexBytes` | opaque binary data, such as saved device registers | `00ff3a` |
| `DateTime` | date and time in UTC, for the real-time clock | `2026-12-21T22:25:36` |

**Checked arithmetic.** Addition and subtraction return no result on overflow, and the caller has to
handle this case. The types have no other arithmetic.

**Sizes need a binary unit.** This applies to the command line, the spec and the API:

- `512MiB` is valid.
- `512` is rejected, because it could mean bytes or MiB.
- `512MB` and `512M` are rejected, because they could mean 512,000,000 bytes. The error message
  suggests `MiB`.

**Validation on creation.** A `MacAddress` is never a multicast address or all zeros. Code that
receives one does not have to check it again.

## Compared with Firecracker and Cloud Hypervisor

This section describes Firecracker 1.19.0 and Cloud Hypervisor 55.0. Both use the type
`GuestAddress` of the `vm-memory` crate, and plain integers for sizes. The API of Firecracker takes
integers with the unit in the field name (`mem_size_mib`). Cloud Hypervisor takes bytes in its API,
and suffixes such as `512M` on its command line, where `M` means MiB.

## Code map

| File | Contents |
|---|---|
| `guest_address.rs` | `GuestAddress` |
| `byte_size.rs` | `ByteSize`, its parser and its errors |
| `mac_address.rs` | `MacAddress` |
| `pci_address.rs` | `PciAddress` |
| `hex_bytes.rs` | `HexBytes` |
| `date_time.rs` | `DateTime`, and time stamps as in RFC 3339 |

## Tests

```bash
cargo test -p kiln-units
```

Property tests check that each text representation parses to the original value, and that no input
makes a parser panic. The calendar is tested with each day of 800 years.
