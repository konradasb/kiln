//! OTLP exporter for the trace spans of a VM, in a confined process.
//!
//! The exporter is a fork of the process whose spans it exports. No thread of a VM therefore needs
//! access to the network, and a slow collector delays nothing but the exporter. The two processes
//! share only a socket. The exporter ends when the last sender has closed its end, which includes
//! the children of a forked VM.
//!
//! The format is OTLP over HTTP in the JSON encoding, which needs no code for protocol buffers.
#![deny(unsafe_code)]
#![cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "without the process, only tests use the modules")
)]

mod connection;
mod delivery;
mod document;
mod endpoint;
mod export_loop;
#[cfg_attr(not(target_os = "linux"), path = "process/absent.rs")]
#[expect(unsafe_code, reason = "a fork is unsafe")]
mod process;
mod settings;
mod variable_list;

pub use endpoint::EndpointError;
pub use process::start;
pub use settings::{ExporterSettings, LogOutput, SettingsError, VARIABLES};
