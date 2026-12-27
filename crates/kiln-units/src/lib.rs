//! Newtypes for guest addresses, sizes and other quantities.
//!
//! Guest addresses, host addresses, sizes in bytes and sizes in MiB are all integers. Separate
//! types turn a mix-up into a compile error. All arithmetic on them is checked, because a guest or
//! a client can control the values.
#![forbid(unsafe_code)]

mod byte_size;
mod date_time;
mod guest_address;
mod hex_bytes;
mod mac_address;
mod pci_address;

pub use byte_size::{ByteSize, ParseByteSizeError};
pub use date_time::{DateTime, rfc3339};
pub use guest_address::GuestAddress;
pub use hex_bytes::HexBytes;
pub use mac_address::{InvalidMacAddress, MacAddress};
pub use pci_address::{InvalidPciAddress, PciAddress};
