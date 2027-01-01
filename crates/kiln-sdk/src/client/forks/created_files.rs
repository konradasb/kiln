//! The files that a fork creates for one VM, and their removal if the VM does not use them.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf, absolute};

use kiln_api::{NewChild, NewNetwork, NewOverlay, NewVsock};
use kiln_overlay::Layers;
use kiln_spec::{DiskSpec, VmSpec, descriptor_in};
use kiln_unix_socket::ListenError;
use rustix::fs::OFlags;

use crate::created_socket::CreatedSocket;
use crate::fork_files::{OverlayNames, create_overlay_for, listen, open_tap, open_vhost_of_child};
use crate::{Child, ChildNetwork, Error, OverlayLocation};

/// The sockets and overlays that were created for a VM. They are removed when this is dropped,
/// unless they are kept.
#[derive(Debug, Default)]
pub(super) struct CreatedFiles {
    /// The paths of the overlays.
    overlays: Vec<PathBuf>,
    /// The sockets, of which the first one is for the API of a child.
    sockets: Vec<CreatedSocket>,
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
        let card_of = |id: &str| {
            let mut cards = parent.networks.iter();
            cards.find(|card| card.id.as_deref() == Some(id))
        };
        let networks = child.networks.into_iter().map(|(id, network)| {
            let network = match network {
                ChildNetwork::Tap(name) => {
                    let card = card_of(&id);
                    NewNetwork {
                        vhost: card.map_or_default(open_vhost_of_child),
                        ..open_tap(&name, card.map_or(1, |card| card.queues))?
                    }
                }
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

    /// Returns the API socket of a child.
    pub(super) fn api_socket(&self) -> Option<&CreatedSocket> {
        self.sockets.first()
    }

    /// Creates a socket.
    fn listen(&mut self, path: &Path) -> Result<OwnedFd, Error> {
        let listener = listen(path)?;
        self.sockets.push(CreatedSocket::at(path).map_err(|source| {
            Error::ChildSocket(ListenError::Refused {
                path: path.to_owned(),
                source,
            })
        })?);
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
            // The number of a descriptor was only valid for the request that created the VM.
            let is_known = |path: &&PathBuf| descriptor_in(path).is_none();
            let directory = disk.temporary_overlay.as_ref().filter(is_known);
            let current = disk.overlay.as_ref().filter(is_known);
            let overlay = match (chosen.get(&id), directory, current) {
                (Some(location), _, _) => create_overlay_for(disk, location)?,
                (None, Some(directory), _) => {
                    create_overlay_for(disk, &OverlayLocation::Temporary(directory.clone()))?
                }
                (None, None, Some(path)) => {
                    check_overlay(path).map_err(|source| Error::Overlay {
                        path: path.clone(),
                        source,
                    })?;
                    names.create_beside_for(disk, path)?
                }
                (None, None, None) => {
                    return Err(Error::InvalidRequest(format!(
                        "the overlay of the disk `{id}` was passed as a file descriptor, so the \
                         location of a new one must be specified"
                    )));
                }
            };
            self.overlays.extend(overlay.overlay.clone());
            overlays.insert(id, overlay);
        }
        Ok(overlays)
    }

    /// Keeps the overlays that the parent uses, and removes the others. Without a spec, the parent
    /// has ended. It is then unknown which ones it used, and all that have content are kept.
    pub(super) fn keep_used(mut self, spec: Option<&VmSpec>) {
        self.overlays.retain(|path| match spec {
            Some(spec) => {
                // Another fork makes the overlay a layer.
                let mut disks = spec.disks.iter();
                !disks.any(|disk| {
                    disk.overlay
                        .iter()
                        .chain(&disk.layers)
                        .any(|used| used == path)
                })
            }
            None => fs::metadata(path).is_ok_and(|file| file.len() == 0),
        });
    }

    /// Keeps all files.
    pub(super) fn keep(mut self) {
        self.overlays.clear();
        self.sockets.clear();
    }
}

/// Checks that a file is an overlay of Kiln. The path comes from the process of the VM, and decides
/// where this program creates a file to which that process can write.
fn check_overlay(path: &Path) -> io::Result<()> {
    let refused = |problem: &dyn Display| {
        let hint = "specify the location of the new overlay";
        io::Error::new(ErrorKind::InvalidInput, format!("{problem}; {hint}"))
    };
    // Opening another kind of file can block or have an effect on a device.
    if !fs::metadata(path)?.is_file() {
        return Err(refused(&"it is not a regular file"));
    }
    let non_blocking = OFlags::NONBLOCK.bits().cast_signed();
    let file = File::options()
        .read(true)
        .custom_flags(non_blocking)
        .open(path)?;
    let header = Layers::metadata_size(&file);
    header.map(drop).map_err(|error| refused(&error))
}

impl Drop for CreatedFiles {
    fn drop(&mut self) {
        let overlays = self
            .overlays
            .iter()
            .map(|path| (&**path, fs::remove_file(path)));
        let sockets = self
            .sockets
            .iter()
            .map(|socket| (socket.path(), socket.remove()));
        for (path, removed) in overlays.chain(sockets) {
            match removed {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    log::warn!("cannot remove {}: {error}", path.display());
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_passed_overlay_does_not_determine_the_place_of_a_new_one() {
        let passed = || Some(PathBuf::from("/dev/fd/5"));
        for (overlay, temporary_overlay) in [(passed(), None), (None, passed())] {
            let mut parent = VmSpec::default();
            parent.disks.push(DiskSpec {
                id: Some("disk0".to_owned()),
                overlay,
                temporary_overlay,
                ..DiskSpec::new("/disk")
            });
            let names = &mut OverlayNames::default();
            let create = |chosen: &_, names: &mut _| {
                let created = CreatedFiles::default().overlays(&parent, chosen, names);
                created.map(|overlays| overlays.len())
            };
            let error = create(&BTreeMap::new(), names).unwrap_err();
            assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
            let place = OverlayLocation::Temporary(std::env::temp_dir());
            let chosen = BTreeMap::from([("disk0".to_owned(), place)]);
            assert_eq!(create(&chosen, names).unwrap(), 1);
        }
    }
}
