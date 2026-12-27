//! The files that a fork creates for one VM, and their removal if the VM does not use them.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf, absolute};

use kiln_api::{NewChild, NewOverlay, NewVsock};
use kiln_spec::{DiskSpec, VmSpec, descriptor_in};

use crate::fork_files::{OverlayNames, create_overlay, listen, open_tap};
use crate::{Child, ChildNetwork, Error, OverlayLocation};

/// The sockets and overlays that were created for a VM. They are removed when this is dropped,
/// unless they are kept.
#[derive(Debug, Default)]
pub(super) struct CreatedFiles {
    /// The paths of the files.
    paths: Vec<PathBuf>,
}

impl CreatedFiles {
    /// Creates the files of a child, and opens its networks.
    pub(super) fn child(
        &mut self,
        parent: &VmSpec,
        child: Child,
        names: &mut OverlayNames,
    ) -> Result<NewChild<OwnedFd>, Error> {
        let listener = self.listen(&child.socket)?;
        let vsock = child.vsock_socket.map(|socket| {
            Ok::<_, Error>(NewVsock {
                listener: self.listen(&socket)?,
                // The API accepts only absolute paths.
                socket: absolute(&socket).unwrap_or(socket),
                cid: child.cid,
            })
        });
        let vsock = vsock.transpose()?;
        let queues_of = |id: &str| {
            let mut cards = parent.networks.iter();
            let card = cards.find(|card| card.id.as_deref() == Some(id));
            card.map_or(1, |card| card.queues)
        };
        let networks = child.networks.into_iter().map(|(id, network)| {
            let network = match network {
                ChildNetwork::Tap(name) => open_tap(&name, queues_of(&id))?,
                ChildNetwork::Open(network) => network,
            };
            Ok((id, network))
        });
        Ok(NewChild {
            name: child.name,
            listener,
            stdin: child.stdin,
            stdout: child.stdout,
            keep: child.keep_output,
            stderr: child.stderr,
            networks: networks.collect::<Result<_, Error>>()?,
            vsock,
            disks: self.overlays(parent, &child.disks, names)?,
            metadata: child.metadata,
        })
    }

    /// Creates a socket.
    fn listen(&mut self, path: &Path) -> Result<OwnedFd, Error> {
        let listener = listen(path)?;
        self.paths.push(path.to_owned());
        Ok(listener)
    }

    /// Creates an overlay for each disk of the parent that has one: at the chosen location, or of
    /// the same kind.
    pub(super) fn overlays(
        &mut self,
        parent: &VmSpec,
        chosen: &BTreeMap<String, OverlayLocation>,
        names: &mut OverlayNames,
    ) -> Result<BTreeMap<String, NewOverlay<OwnedFd>>, Error> {
        let has_overlay = |id: &String| {
            let disk = parent
                .disks
                .iter()
                .find(|disk| disk.id.as_ref() == Some(id));
            disk.is_some_and(DiskSpec::has_overlay)
        };
        if let Some(id) = chosen.keys().find(|id| !has_overlay(id)) {
            return Err(Error::InvalidRequest(format!(
                "the VM has no disk `{id}` with an overlay"
            )));
        }
        let mut overlays = BTreeMap::new();
        for disk in parent.disks.iter().filter(|disk| disk.has_overlay()) {
            let id = disk.id.clone().unwrap_or_default();
            let overlay = match (chosen.get(&id), &disk.temporary_overlay, &disk.overlay) {
                (Some(location), _, _) => create_overlay(location)?,
                (None, Some(directory), _) => {
                    create_overlay(&OverlayLocation::Temporary(directory.clone()))?
                }
                (None, None, Some(path)) if descriptor_in(path).is_none() => {
                    names.create_beside(path)?
                }
                (None, None, _) => {
                    return Err(Error::InvalidRequest(format!(
                        "the overlay of the disk `{id}` was passed as a file descriptor, so the \
                         location of a new one must be specified"
                    )));
                }
            };
            self.paths.extend(overlay.overlay.clone());
            overlays.insert(id, overlay);
        }
        Ok(overlays)
    }

    /// Keeps the overlays that the parent uses, and removes the others. Without a spec, it is
    /// unknown which ones the parent uses, and all that have content are kept.
    pub(super) fn keep_used(mut self, spec: Option<&VmSpec>) {
        self.paths.retain(|path| match spec {
            Some(spec) => {
                let mut disks = spec.disks.iter();
                !disks.any(|disk| disk.overlay.as_ref() == Some(path))
            }
            None => fs::metadata(path).is_ok_and(|file| file.len() == 0),
        });
    }

    /// Keeps all files.
    pub(super) fn keep(mut self) {
        self.paths.clear();
    }
}

impl Drop for CreatedFiles {
    fn drop(&mut self) {
        for path in &self.paths {
            match fs::remove_file(path) {
                // A child that ended has removed its sockets.
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    log::warn!("cannot remove {}: {error}", path.display());
                }
                _ => {}
            }
        }
    }
}
