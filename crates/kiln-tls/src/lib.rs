//! TLS configuration for the API over TCP and for public servers.
//!
//! The API uses mutual TLS. The host end is `kiln expose`, in the crate `kiln-tls-gateway`. The
//! client end is `kiln-sdk`. Both read PEM files, and must agree on the TLS version, the algorithms
//! and the TCP options. Therefore one crate decides all of that:
//!
//! - [`HostCredentials`] and [`ClientCredentials`] turn PEM files into a `rustls` configuration.
//! - [`public_client_config`] is for servers that identify their clients in another way, such as
//!   registries of container images. By default, it trusts the authorities of the host.
//! - [`set_tcp_options`] detects a dead peer and avoids delays.
#![forbid(unsafe_code)]

mod credentials;
mod public_servers;
mod tcp_options;
#[cfg(any(test, feature = "test-authority"))]
mod test_authority;

pub use credentials::{ClientCredentials, CredentialsError, HostCredentials};
pub use public_servers::{certificate_bundle, public_client_config};
pub use tcp_options::set_tcp_options;
#[cfg(any(test, feature = "test-authority"))]
pub use test_authority::{TestAuthority, TestIdentity};
