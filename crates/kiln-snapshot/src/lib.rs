//! Snapshot format, with support for older versions.
//!
//! `docs/snapshot-format.md` specifies the format for programs that read, store or move snapshots.
//! This crate implements the state file, the page map of incremental snapshots, the lookup of pages
//! in a chain of snapshots, and streams. Guest memory is a plain file, and disks are layers in the
//! format of `kiln-overlay`.
//!
//! The crates of the devices and vCPUs define the types of their saved state, for the newest format
//! only. The state is JSON. Functions that are independent of these types convert older formats
//! step by step ([`format`](mod@format)).
//!
//! Snapshots are untrusted. All input is validated. No input can cause a panic or an unbounded
//! allocation.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod checksum;
mod description;
mod disk;
pub mod format;
mod memory_chain;
mod page_set;
mod records;
mod snapshot_directory;
mod state_file;
mod stream;
mod working_set;

pub use checksum::{Checksum, Digest, RunningChecksum};
pub use description::{Description, SnapshotId};
pub use disk::{DiskContents, SavedDisk};
pub use memory_chain::{MemoryChain, PAGE_SIZE};
pub use page_set::{PageSet, PageSetError};
pub use records::{RecordError, RecordReader, RecordWriter, Run, runs};
pub use snapshot_directory::{FileError, SnapshotDirectory, add_file};
pub use state_file::{
    ReadError, StateText, WriteError, is_complete_state, read_description, read_state,
    read_state_text, write_state,
};
pub use stream::{
    ReceiveError, SnapshotSink, SnapshotStream, StreamError, StreamWriter, is_snapshot_stream,
    receive_snapshot,
};
pub use working_set::{WorkingSet, WorkingSetError};

/// The name of the file with the machine state. This file is written last, so a valid state means
/// that the snapshot is complete.
pub const STATE_FILE: &str = "state";

/// The name of the file with guest memory.
pub const MEMORY_FILE: &str = "memory";

/// The name of the file with the page map of an incremental snapshot.
pub const CHANGED_PAGES_FILE: &str = "changed-pages";

/// The name of the optional file with the working set of the guest.
pub const WORKING_SET_FILE: &str = "working-set";
