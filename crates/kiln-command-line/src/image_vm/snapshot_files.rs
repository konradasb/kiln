//! The files of Kiln in snapshots of VMs from container images.
//!
//! Kiln creates the overlay and the initramfs of such a VM, and removes them with the VM. A
//! snapshot therefore contains both. A restored VM receives an overlay and an initramfs of its own,
//! so that it depends neither on the original VM nor on its files. These are always in the image
//! store of the current user, even if the original VM belongs to another store. The same applies to
//! the temporary overlay of a VM in the foreground. A stream has no place for the initramfs.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::iter;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use kiln_image_store::ImageStore;
use kiln_snapshot::{FileError, add_file};
use kiln_spec::{SpecOverrides, VmSpec};
use rustix::fs::OFlags;

use super::VmFiles;
use crate::diagnostics::tell;
use crate::failure::{Failure, host_failure};
use crate::image;
use crate::terminal_text::escape_line;

/// The initramfs in the directory of a snapshot.
const SAVED_INITRAMFS: &str = "initramfs";

/// The maximum size of an initramfs from a snapshot, in bytes. The guest agent has about 1 MB, and
/// the configuration of the guest is much smaller. The file is untrusted.
const MAX_INITRAMFS: u64 = 64 << 20;

/// The files of a restored VM.
#[derive(Debug)]
pub(crate) struct RestoredFiles {
    /// The place of the files.
    files: VmFiles,
    /// The content of the initramfs. Without one, the VM cannot start again.
    initramfs: Option<Vec<u8>>,
}

impl RestoredFiles {
    /// Plans the files of a restored VM with this name, and adds their paths to `overrides`. Paths
    /// that the user has chosen stay unchanged. Returns `None` if the VM needs no files of Kiln.
    ///
    /// `saved` is the spec in the snapshot. `disks` contains the IDs of the disks in a snapshot
    /// directory, and is empty for a stream. `directory` is the path of the snapshot, unless it is
    /// a stream.
    pub(crate) fn plan(
        saved: &VmSpec,
        disks: &[String],
        directory: Option<&Path>,
        name: &str,
        overrides: &mut SpecOverrides,
    ) -> Result<Option<Self>, Failure> {
        let store = image::store_of_user()?;
        let files = VmFiles::of(store.clone(), name);
        let stores: Vec<_> = iter::once(store)
            .chain(VmFiles::original_store(saved))
            .collect();
        let mut is_needed = false;
        let kept = stores
            .iter()
            .flat_map(|store| VmFiles::disks_in(saved, store))
            .map(|id| (id, Some(files.overlay()), None));
        // The directory for all VMs exists once the VM has files.
        let temporary = stores
            .iter()
            .flat_map(|store| VmFiles::temporary_disks_in(saved, store))
            .map(|id| (id, None, Some(files.parent())));
        for (id, overlay, temporary_overlay) in kept.chain(temporary) {
            // Without the content of the disk, only the original overlay is suitable. Every
            // snapshot contains the disks with a temporary overlay.
            if temporary_overlay.is_some() || disks.contains(&id) {
                let disk = overrides.disks.entry(id).or_default();
                if disk.overlay.is_none() && disk.temporary_overlay.is_none() {
                    disk.overlay = overlay;
                    disk.temporary_overlay = temporary_overlay;
                    is_needed = true;
                }
            }
        }
        let mut initramfs = None;
        let original = stores
            .iter()
            .find_map(|store| VmFiles::initramfs_in(saved, store));
        if let Some(original) = original
            && overrides.boot.initramfs.is_none()
        {
            // The original path can belong to a new VM with the same name, and thus contain the
            // command and the environment of another program. A stream has no other source. The
            // snapshots of the API and of a panic have no copy.
            let copy = directory.map(|directory| directory.join(SAVED_INITRAMFS));
            let source = copy.as_deref().unwrap_or(original);
            let content = read(source).inspect_err(|error| {
                tell(format_args!(
                    "warning: `{name}` can neither reboot nor start again after a stop, because \
                     its initramfs {} cannot be read: {error}",
                    escape_line(&source.to_string_lossy())
                ));
            });
            initramfs = content.ok();
            overrides.boot.initramfs = Some(files.initramfs());
            // Even without content: the file of an earlier VM with this name must not remain.
            is_needed = true;
        }
        Ok(is_needed.then_some(Self { files, initramfs }))
    }

    /// Writes the files. The caller has reserved the name of the VM.
    pub(crate) fn write(&self) -> Result<(), Failure> {
        self.files.write(self.initramfs.as_deref())
    }

    /// Removes the files, because the VM could not be created.
    pub(crate) fn remove_after_failure(&self) {
        self.files.remove_after_failure();
    }
}

/// The initramfs of a VM from an image, for its next snapshot.
#[derive(Debug)]
pub(crate) struct InitramfsCopy {
    /// The path of the original.
    original: PathBuf,
    /// The content.
    content: Vec<u8>,
}

impl InitramfsCopy {
    /// Reads the initramfs of a VM from an image in `store`. Returns `None` if the VM has none, or
    /// if the file no longer exists.
    pub(crate) fn read(spec: &VmSpec, store: &ImageStore) -> Result<Option<Self>, Failure> {
        let Some(original) = VmFiles::initramfs_in(spec, store) else {
            return Ok(None);
        };
        let content = read_if_present(original).map_err(|error| not_added(&error))?;
        if content.is_none() {
            tell(format_args!(
                "warning: a VM from this snapshot can neither reboot nor start again after a \
                 stop, because {} no longer exists",
                original.display()
            ));
        }
        Ok(content.map(|content| Self {
            original: original.to_owned(),
            content,
        }))
    }

    /// Adds the initramfs to the new snapshot in `directory`. The snapshot must remain after a
    /// failure, because the next incremental one can only have this parent.
    pub(crate) fn write_to(&self, directory: &Path) -> Result<(), Failure> {
        add_initramfs(directory, &self.content).map_err(|error| Failure {
            fix: Some(format!(
                "the rest of the snapshot is complete, so copy {} to {}",
                self.original.display(),
                directory.join(SAVED_INITRAMFS).display()
            )),
            ..not_added(&error)
        })
    }
}

/// Adds an initramfs to the snapshot in a directory. Like the rest of the snapshot, the file
/// survives a power failure of the host.
fn add_initramfs(directory: &Path, content: &[u8]) -> io::Result<()> {
    let write = |mut file: &File| {
        file.write_all(content).map_err(|source| FileError {
            path: directory.join(SAVED_INITRAMFS),
            source,
        })
    };
    add_file(directory, SAVED_INITRAMFS, write).map_err(|error| error.source)
}

/// Adds the initramfs in the snapshot `from`, if there is one, to the merged snapshot in `to`.
pub(crate) fn copy_saved_initramfs(from: &Path, to: &Path) -> Result<(), Failure> {
    let content = read_if_present(&from.join(SAVED_INITRAMFS));
    let copied = content.and_then(|content| match content {
        Some(content) => add_initramfs(to, &content),
        None => Ok(()),
    });
    copied.map_err(|error| not_added(&error))
}

/// Returns the failure for a snapshot that lacks its initramfs.
fn not_added(error: &io::Error) -> Failure {
    host_failure("to add the initramfs to the snapshot", error)
}

/// Reads an initramfs, if it exists.
fn read_if_present(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        content => content.map(Some),
    }
}

/// Reads an initramfs. A snapshot is untrusted. A symbolic link in it could otherwise lead to a
/// file of the host, whose content the guest would receive.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file: File = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_INITRAMFS {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut content = Vec::new();
    file.take(MAX_INITRAMFS).read_to_end(&mut content)?;
    Ok(content)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use kiln_spec::DiskSpec;
    use kiln_test_files::TestDirectory;

    use super::*;

    /// Returns the spec of a VM `web` from an image in a store, with a disk of the user.
    fn spec(store: ImageStore) -> VmSpec {
        let image = format!("sha256-{}-v1.ext4", "0".repeat(64));
        let image = store.directory().join(image);
        let files = VmFiles::of(store, "web");
        let mut spec = VmSpec::default();
        spec.boot.initramfs = Some(files.initramfs());
        for (id, overlay) in [("root", files.overlay()), ("own", "/own.overlay".into())] {
            let mut disk = DiskSpec::new(&image);
            disk.id = Some(id.to_owned());
            disk.overlay = Some(overlay);
            spec.disks.push(disk);
        }
        spec
    }

    /// Plans the files of a VM `web2` from a snapshot of a VM in the store of the user.
    fn plan(
        disks: &[&str],
        directory: Option<&Path>,
        overrides: &mut SpecOverrides,
    ) -> Option<RestoredFiles> {
        let spec = spec(image::store_of_user().unwrap());
        plan_from(&spec, disks, directory, overrides)
    }

    /// Plans the files of a VM `web2` from a snapshot with this spec.
    fn plan_from(
        spec: &VmSpec,
        disks: &[&str],
        directory: Option<&Path>,
        overrides: &mut SpecOverrides,
    ) -> Option<RestoredFiles> {
        let disks: Vec<_> = disks.iter().map(|&id| id.to_owned()).collect();
        RestoredFiles::plan(spec, &disks, directory, "web2", overrides).unwrap()
    }

    #[test]
    fn a_restored_vm_has_files_of_its_own() {
        let directory = TestDirectory::new("own");
        fs::write(directory.join(SAVED_INITRAMFS), "agent").unwrap();
        let mut overrides = SpecOverrides::default();
        let files = plan(&["root", "own"], Some(&directory), &mut overrides).unwrap();
        let vm_files = VmFiles::of(image::store_of_user().unwrap(), "web2");
        assert_eq!(files.initramfs.as_deref(), Some(&b"agent"[..]));
        assert_eq!(overrides.boot.initramfs, Some(vm_files.initramfs()));
        assert_eq!(overrides.disks["root"].overlay, Some(vm_files.overlay()));
        // The user chooses the place of the other disk.
        assert!(!overrides.disks.contains_key("own"));
    }

    #[test]
    fn a_vm_from_another_store_gets_files_in_the_store_of_the_user() {
        let directory = TestDirectory::new("other-store");
        fs::write(directory.join(SAVED_INITRAMFS), "agent").unwrap();
        let spec = spec(ImageStore::new("/other/images".into()));
        let mut overrides = SpecOverrides::default();
        let files = plan_from(&spec, &["root", "own"], Some(&directory), &mut overrides).unwrap();
        let vm_files = VmFiles::of(image::store_of_user().unwrap(), "web2");
        assert_eq!(files.files, vm_files);
        assert_eq!(files.initramfs.as_deref(), Some(&b"agent"[..]));
        assert_eq!(overrides.boot.initramfs, Some(vm_files.initramfs()));
        assert_eq!(overrides.disks["root"].overlay, Some(vm_files.overlay()));
        assert!(!overrides.disks.contains_key("own"));
    }

    #[test]
    fn a_temporary_overlay_of_kiln_is_in_the_store_of_the_user() {
        let store_of_user = image::store_of_user().unwrap();
        for store in [
            store_of_user.clone(),
            ImageStore::new("/other/images".into()),
        ] {
            let mut spec = spec(store.clone());
            let directories = [store.vm_directory(), "/var/tmp".into()];
            for (disk, directory) in spec.disks.iter_mut().zip(directories) {
                disk.overlay = None;
                disk.temporary_overlay = Some(directory);
            }
            // The disks in a stream are not listed.
            for disks in [&["root", "own"][..], &[]] {
                let mut overrides = SpecOverrides::default();
                assert!(plan_from(&spec, disks, None, &mut overrides).is_some());
                let root = &overrides.disks["root"];
                assert_eq!(root.temporary_overlay, Some(store_of_user.vm_directory()));
                assert_eq!(root.overlay, None);
                assert!(!overrides.disks.contains_key("own"));
            }
        }
    }

    #[test]
    fn a_vm_with_files_of_the_user_keeps_them() {
        let from_image = spec(ImageStore::new("/other/images".into()));
        let mut other_disk = from_image.clone();
        other_disk.disks[0].path = "/other/images/root.ext4".into();
        let mut other_directory = from_image.clone();
        other_directory.boot.initramfs = Some("/other/images/web/initramfs.cpio".into());
        let mut other_name = from_image.clone();
        other_name.boot.initramfs = Some("/other/images/vms/web/agent.cpio".into());
        let mut relative = from_image.clone();
        relative.boot.initramfs = Some("vms/web/initramfs.cpio".into());
        for spec in [other_disk, other_directory, other_name, relative] {
            let mut overrides = SpecOverrides::default();
            assert!(plan_from(&spec, &["root", "own"], None, &mut overrides).is_none());
            assert_eq!(overrides, SpecOverrides::default());
        }
    }

    #[test]
    fn the_paths_of_the_user_stay() {
        let mut overrides = SpecOverrides::default();
        overrides.boot.initramfs = Some("/other".into());
        let disk = overrides.disks.entry("root".to_owned()).or_default();
        disk.temporary_overlay = Some("/var/tmp".into());
        let before = overrides.clone();
        assert!(plan(&["root"], None, &mut overrides).is_none());
        assert_eq!(overrides, before);
    }

    #[test]
    fn a_disk_outside_the_snapshot_keeps_its_overlay() {
        let mut overrides = SpecOverrides::default();
        plan(&[], None, &mut overrides);
        assert!(overrides.disks.is_empty());
    }

    #[test]
    fn the_initramfs_of_another_vm_is_not_used() {
        let directory = TestDirectory::new("replaced");
        let store = ImageStore::new(directory.join("images"));
        let spec = spec(store.clone());
        // A new VM has the name of the original one.
        let files = VmFiles::of(store, "web");
        files.write(Some(b"another agent")).unwrap();
        let snapshot = directory.join("snapshot");
        fs::create_dir(&snapshot).unwrap();
        let mut overrides = SpecOverrides::default();
        let restored = plan_from(&spec, &["root"], Some(&snapshot), &mut overrides).unwrap();
        assert_eq!(restored.initramfs, None);
        // A later start must not find it either.
        let own = VmFiles::of(image::store_of_user().unwrap(), "web2");
        assert_eq!(overrides.boot.initramfs, Some(own.initramfs()));
        // This also applies to a VM that needs no other file.
        let mut overrides = SpecOverrides::default();
        assert!(plan_from(&spec, &[], Some(&snapshot), &mut overrides).is_some());
    }

    #[test]
    fn an_initramfs_that_cannot_be_added_leaves_the_snapshot() {
        let directory = TestDirectory::new("not-added");
        let store = ImageStore::new(directory.join("images"));
        let spec = spec(store.clone());
        assert!(InitramfsCopy::read(&spec, &store).unwrap().is_none());
        let files = VmFiles::of(store.clone(), "web");
        files.write(Some(b"agent")).unwrap();
        let copy = InitramfsCopy::read(&spec, &store).unwrap().unwrap();
        fs::create_dir(directory.join(SAVED_INITRAMFS)).unwrap();
        let failure = copy.write_to(&directory).unwrap_err();
        let fix = failure.fix.unwrap();
        for path in [files.initramfs(), directory.join(SAVED_INITRAMFS)] {
            assert!(fix.contains(path.to_str().unwrap()), "{fix}");
        }
        assert!(directory.exists());

        // The command fails before the snapshot if it cannot read the file.
        fs::remove_file(files.initramfs()).unwrap();
        fs::create_dir(files.initramfs()).unwrap();
        assert!(InitramfsCopy::read(&spec, &store).is_err());
    }

    #[test]
    fn an_interrupted_addition_does_not_prevent_another() {
        let directory = TestDirectory::new("interrupted");
        let [from, to] = ["from", "to"].map(|name| directory.join(name));
        for snapshot in [&from, &to] {
            fs::create_dir(snapshot).unwrap();
        }
        fs::write(from.join(SAVED_INITRAMFS), "agent").unwrap();
        // The command was killed during an earlier attempt.
        fs::write(to.join(format!("{SAVED_INITRAMFS}.unfinished")), "ag").unwrap();
        copy_saved_initramfs(&from, &to).unwrap();
        let names = fs::read_dir(&to).unwrap();
        let names: Vec<_> = names.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, [SAVED_INITRAMFS]);
        assert_eq!(fs::read(to.join(SAVED_INITRAMFS)).unwrap(), b"agent");
    }

    #[test]
    fn a_link_in_a_snapshot_is_not_followed() {
        let directory = TestDirectory::new("link");
        fs::write(directory.join("secret"), "secret").unwrap();
        symlink(directory.join("secret"), directory.join(SAVED_INITRAMFS)).unwrap();
        assert!(read(&directory.join(SAVED_INITRAMFS)).is_err());
        assert_eq!(read(&directory.join("secret")).unwrap(), b"secret");
    }
}
