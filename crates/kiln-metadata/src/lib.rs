//! Instance metadata service for the guest, at 169.254.169.254.
//!
//! The virtio-net device passes the frames for this address to the service, and receives the
//! response frames for the guest. The network of the host is not involved, so the service works
//! with any tap device, in a jail and in each child of a fork.
//!
//! A request passes through three layers in independent modules: `frame` parses the headers,
//! `connection` implements TCP, and `answer` implements HTTP. The layers are much simpler than a
//! general network stack. Both ends are on the same host, so frames arrive in order and are rarely
//! lost. A connection carries one request, and closes after the response. There are no timers.
//!
//! All state that a guest can create is bounded. When a limit is reached, a new entry replaces the
//! oldest.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod answer;
mod connection;
mod document;
mod frame;
mod service;
mod tokens;

use std::net::Ipv4Addr;

pub use service::MetadataService;

/// The address of the service, which is the same in all major clouds.
pub const ADDRESS: Ipv4Addr = Ipv4Addr::new(169, 254, 169, 254);
