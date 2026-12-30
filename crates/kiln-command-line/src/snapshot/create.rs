//! `kiln snapshot create`: saves a VM to a directory or to standard output.

#[cfg(target_os = "linux")]
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use kiln_error_codes::ErrorCode;
#[cfg(target_os = "linux")]
use kiln_image_store::ImageStore;
use kiln_sdk::{SnapshotDisks, SnapshotOptions};
use kiln_snapshot::SnapshotId;

use super::inspect::read;
use super::progress_line::ProgressLine;
use super::stream_file::STANDARD_STREAM;
#[cfg(target_os = "linux")]
use super::stream_file::enlarge_pipe;
use crate::Error;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
#[cfg(target_os = "linux")]
use crate::image_vm::{VmFiles, save_initramfs};
use crate::named_vm::NamedVm;

/// The arguments of `kiln snapshot create`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln snapshot create web /var/lib/snapshots/web-1
  kiln snapshot create --parent web-1 web web-2
  kiln snapshot create web - > web.snapshot

The command prints the ID of the snapshot. A snapshot contains the whole memory of the guest,
including all secrets, so protect its files.

The snapshot contains all guest writes to disks with a `temporary_overlay`, and to the root disk of a
VM from a container image. With --with-disks, it also contains the writes to other disks with an
`overlay`. It never contains the images below the
overlays. Pause the VM and copy all other writable disks yourself before you resume it.

The guest runs while its memory and disks are copied, except for a short pause. The snapshot is of
the moment of that pause.

With --parent, the snapshot is incremental: it contains only the changes since the parent, and a
restore requires both. The spec of the VM must have `memory.track_changes = true`. The parent must
be the last snapshot of the VM, or the snapshot from which the VM was restored.

If the snapshot takes longer than a second, the command shows the progress on the terminal.

To cancel the snapshot, press Ctrl-C or send SIGTERM. The command then removes the incomplete
directory, and a VM that was paused for the snapshot resumes at once.

With - as the directory, the command writes the snapshot to standard output as a stream, and the ID
to standard error. The VM is paused until the reader has consumed the stream. Pass the stream to
`kiln snapshot receive` or `kiln snapshot restore`, on this host or on another one.")]
pub(super) struct Create {
    /// Save only the changes since this snapshot, given as a directory or an ID.
    #[arg(long, value_name = "SNAPSHOT")]
    parent: Option<PathBuf>,
    /// Include the guest's writes to all disks with an overlay.
    #[arg(long)]
    with_disks: bool,
    /// Name of the VM, a unique prefix of it, or the URL of a remote VM.
    #[arg(value_name = "VM")]
    name: String,
    /// New directory for the snapshot, or - for a stream on standard output.
    #[arg(value_name = "DIRECTORY")]
    directory: PathBuf,
}

impl Create {
    /// Saves the VM, and prints the ID of the snapshot.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        #[cfg(target_os = "linux")]
        let spec = vm.vm()?.spec;
        #[cfg(target_os = "linux")]
        let store = store_of(&vm)?;
        #[cfg(target_os = "linux")]
        let default = SnapshotDisks::Named(match &store {
            Some(store) => VmFiles::disks_in(&spec, store),
            None => Vec::new(),
        });
        #[cfg(not(target_os = "linux"))]
        let default = SnapshotDisks::Temporary;
        let options = SnapshotOptions {
            parent: self.parent.as_deref().map(id_of).transpose()?,
            disks: if self.with_disks {
                SnapshotDisks::WithOverlay
            } else {
                default
            },
        };
        if self.directory != Path::new(STANDARD_STREAM) {
            let signals = DeferredSignals::block()?;
            let client = vm.client().cancelled_by(signals.file()?);
            let progress = ProgressLine::show(&client);
            let snapshot = client.save(&self.directory, &options)?;
            drop(progress);
            #[cfg(target_os = "linux")]
            if let (NamedVm::Background(_), Some(store)) = (&vm, &store) {
                save_initramfs(&spec, store, &self.directory)
                    .inspect_err(|_| remove_incomplete(&self.directory))?;
            }
            writeln!(output, "{}", snapshot.id)?;
            return Ok(());
        }
        let stream = io::stdout();
        if stream.is_terminal() {
            return Err(Error::Failure(Failure {
                code: ErrorCode::InvalidValue,
                detail: "a snapshot stream cannot be written to a terminal".to_owned(),
                fix: Some("redirect standard output to a file or a pipe".to_owned()),
            }));
        }
        #[cfg(target_os = "linux")]
        enlarge_pipe(&stream);
        let progress = ProgressLine::show(vm.client());
        let snapshot = vm.client().save_to_stream(&stream, &options)?;
        drop(progress);
        writeln!(io::stderr(), "{}", snapshot.id)?;
        Ok(())
    }
}

/// Removes a new snapshot without all its files. Otherwise, the user could mistake it for a complete
/// one, and could not repeat the command.
#[cfg(target_os = "linux")]
fn remove_incomplete(directory: &Path) {
    if let Err(error) = fs::remove_dir_all(directory) {
        log::warn!("cannot remove {}: {error}", directory.display());
    }
}

/// Returns the image store with the files of a VM. The store of a remote VM is unknown, and is
/// often at the same path as that of this user.
#[cfg(target_os = "linux")]
fn store_of(vm: &NamedVm) -> Result<Option<ImageStore>, Failure> {
    match vm {
        NamedVm::Background(vm) => vm.directory().store(),
        NamedVm::Remote(_) => Ok(ImageStore::of_user().ok()),
    }
}

/// Returns the ID of a snapshot, given its directory or its ID.
fn id_of(parent: &Path) -> Result<String, Failure> {
    let id = parent.to_str().and_then(|text| text.parse().ok());
    match id {
        Some::<SnapshotId>(id) if !parent.exists() => Ok(id.to_string()),
        _ => Ok(read(parent)?.0.id.to_string()),
    }
}
