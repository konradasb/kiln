//! Snapshots as files or as a stream: creation, restore and merge.
//!
//! No thread of a VM process can open a file after the start of the guest. A client that wants a
//! snapshot therefore opens the files and passes them. The snapshot can thus only be written to
//! locations to which the client can write, regardless of the permissions of the VM process.
//!
//! A snapshot can also be a stream, for which the client passes one open file, such as a pipe. A
//! stream has the same content as the files.
//!
//! A crash dump for a debugger is written in the same way, as an ELF core file.
//!
//! The loader thread also writes the memory, so the VM still processes other requests. The guest
//! runs meanwhile, except during the copy of the last pages.

mod chain;
mod disk_sync;
mod error;
mod files;
mod job;
mod memory_pass;
mod merging;
mod progress;
mod recording;
mod saved_directory;
mod saved_vm;
mod served_disks;
mod stream_files;
mod stream_restore;
mod target;

pub use error::{RestoreError, SnapshotError};
pub(crate) use files::problem_of;
pub use files::{IncrementalFiles, SnapshotFile, SnapshotFiles};
pub(crate) use job::{
    CopiedDisk, FinishedLiveCopy, MemoryView, OtherDisk, SavedContents, SnapshotJob, Written,
    random_snapshot_id,
};
pub use job::{LayerCounts, Saved, SavedDump};
pub(crate) use memory_pass::{MemoryPass, PassPages};
pub use merging::{SnapshotMergeError, merge_snapshots};
pub use progress::SnapshotProgress;
pub use recording::RecordError;
pub(crate) use recording::check_file;
pub use saved_vm::SavedVm;
pub(crate) use saved_vm::read_machine;
pub(crate) use stream_restore::TemporaryFile;
pub use target::{DumpTarget, SnapshotTarget, StreamTarget};
