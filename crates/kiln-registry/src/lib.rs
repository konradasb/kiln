//! Client for registries of container images.
//!
//! [`Registry::find_image`] resolves the name of an image to its [`ImageDocuments`], and
//! [`Registry::download_layers`] writes the layers to open files. [`Credentials`] come from the
//! configuration of Docker.
//!
//! A registry is untrusted, and so is every server to which it redirects a request. All content is
//! compared with its digest, all sizes are limited, and credentials are sent only to the registry
//! and to its token server. The two functions of [`Registry`] open no files, so they can run in a
//! confined process.
#![forbid(unsafe_code)]

mod authorities;
mod authorization;
mod base64;
mod challenge;
mod connection;
mod credentials;
mod download;
mod error;
mod http_client;
mod proxy;
mod redirection;
mod registry;
mod response;
mod retry;
mod token;
mod url;
#[cfg(any(test, feature = "verification"))]
pub mod verification;

pub use credentials::Credentials;
pub use download::LayerFile;
pub use error::RegistryError;
pub use registry::{ImageDocuments, Registry, Transport};

#[cfg(test)]
mod tests;
