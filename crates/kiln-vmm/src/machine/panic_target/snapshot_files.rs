//! The files for a snapshot of a panicked guest.
//!
//! The process opens the directory only to create the files. An open directory would let a
//! compromised process access other files in it.

use std::fs::{DirBuilder, File};
use std::io::{self, ErrorKind, Seek};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use kiln_snapshot::{MEMORY_FILE, STATE_FILE, SavedDisk, is_complete_state};
use kiln_spec::DiskSpec;
use rustix::fs::{Mode, OFlags};

use super::lock;
use crate::PassedFiles;
use crate::regular_files::create_regular_in;
use crate::snapshot::SnapshotFiles;

/// Opens or creates the files for a snapshot with all disks that have an overlay. Creates the
/// directory if it does not exist. Returns `None` if the directory already contains a snapshot.
///
/// The files of an incomplete snapshot are opened again. They keep their content until the next
/// panic.
pub(super) fn open_snapshot_files(
    path: &Path,
    disks: &[DiskSpec],
    passed: &PassedFiles,
) -> io::Result<Option<SnapshotFiles>> {
    let directory = open_directory(path, passed)?;
    let create = |name: &str| create_regular_in(directory.as_fd(), Path::new(name));
    // The lock of this file protects the whole directory.
    let state = create(STATE_FILE)?;
    lock(&state)?;
    if has_snapshot(&state)? {
        return Ok(None);
    }
    let disks = disks.iter().filter(|disk| disk.has_overlay());
    let disks = disks.map(|disk| {
        let id = disk.id.clone().unwrap_or_default();
        let file = create(&SavedDisk::file_name(&id))?;
        Ok((id, file))
    });
    Ok(Some(SnapshotFiles {
        state,
        memory: create(MEMORY_FILE)?,
        incremental: None,
        disks: disks.collect::<io::Result<_>>()?,
    }))
}

/// Opens the directory, which can be a passed one. Creates it if it does not exist.
fn open_directory(path: &Path, passed: &PassedFiles) -> io::Result<OwnedFd> {
    if let Some(directory) = passed.duplicate(path)? {
        return Ok(directory);
    }
    // The snapshot contains all secrets in the memory of the guest.
    match DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(rustix::fs::open(path, flags, Mode::empty())?)
}

/// Returns whether this state file belongs to a complete snapshot, in any format. Until the end of
/// a snapshot, the file is empty or contains only zeros. A kill of the process can leave a part of
/// the state.
pub(super) fn has_snapshot(mut state: &File) -> io::Result<bool> {
    state.rewind()?;
    is_complete_state(state)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{FileExt, symlink};
    use std::path::PathBuf;
    use std::time::Duration;
    use std::{env, fs, process, thread};

    use kiln_snapshot::{Description, PAGE_SIZE, SnapshotId, write_state};
    use serde_json::json;

    use super::*;

    /// Returns the path of a new directory for a test, which does not exist yet.
    fn directory(name: &str) -> PathBuf {
        env::temp_dir().join(format!("kiln-panic-{name}-{}", process::id()))
    }

    /// Returns disks with a temporary overlay, with a persistent one and without any.
    fn disks() -> Vec<DiskSpec> {
        let disks = json!([
            { "id": "scratch", "path": "/a", "temporary_overlay": "/tmp" },
            { "id": "data", "path": "/b", "overlay": "/b.overlay" },
            { "id": "tools", "path": "/c", "read_only": true },
        ]);
        serde_json::from_value(disks).unwrap()
    }

    /// Opens the files in a directory at a path.
    fn open(path: &Path) -> io::Result<Option<SnapshotFiles>> {
        open_snapshot_files(path, &disks(), &PassedFiles::default())
    }

    /// Writes the state of a complete snapshot.
    fn complete(files: &SnapshotFiles) {
        let description = Description {
            id: SnapshotId::from_random([7; 16]),
            parent: None,
            kiln: "1.0.0".to_owned(),
            architecture: env::consts::ARCH.to_owned(),
            created: "2026-12-28T00:00:00Z".to_owned(),
            memory_bytes: PAGE_SIZE,
            page_bytes: PAGE_SIZE,
            changed_pages_crc32: None,
            disks: Vec::new(),
        };
        let mut state = Vec::new();
        write_state(&mut state, &description, &json!({})).unwrap();
        files.state.write_all_at(&state, 0).unwrap();
    }

    #[test]
    fn the_directory_contains_a_file_for_each_disk_with_an_overlay() {
        let path = directory("new");
        let files = open(&path).unwrap().unwrap();
        assert!(files.disks.keys().eq(["data", "scratch"]));
        files.check().unwrap();
        let names = fs::read_dir(&path).unwrap();
        let mut names: Vec<_> = names.map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["disk-data", "disk-scratch", "memory", "state"]);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn two_vms_cannot_use_the_same_directory() {
        let path = directory("locked");
        let files = open(&path).unwrap();
        let error = open(&path).unwrap_err();
        assert_eq!(error.to_string(), "another VM uses it");
        // The host can release the files of a killed process only after the start of the next one.
        let previous = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            drop(files);
        });
        open(&path).unwrap().unwrap();
        previous.join().unwrap();
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_complete_snapshot_is_kept_and_an_incomplete_one_is_replaced() {
        let path = directory("kept");
        let files = open(&path).unwrap().unwrap();
        files.state.set_len(4096).unwrap();
        files.memory.set_len(4096).unwrap();
        drop(files);
        let files = open(&path).unwrap().unwrap();
        files.clear().unwrap();
        files.check().unwrap();
        complete(&files);
        assert!(has_snapshot(&files.state).unwrap());
        drop(files);
        assert!(open(&path).unwrap().is_none());
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_snapshot_with_an_incomplete_state_is_replaced() {
        let path = directory("cut");
        let files = open(&path).unwrap().unwrap();
        complete(&files);
        let length = files.state.metadata().unwrap().len();
        // The process was killed while it was writing the state. The size of the file can be set
        // before.
        for incomplete in [length, length - 1] {
            files.state.set_len(length - 1).unwrap();
            files.state.set_len(incomplete).unwrap();
            assert!(!has_snapshot(&files.state).unwrap(), "{incomplete}");
        }
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_link_in_the_directory_is_not_followed() {
        let path = directory("link");
        fs::create_dir(&path).unwrap();
        let target = path.join("target");
        symlink(&target, path.join("memory")).unwrap();
        open(&path).unwrap_err();
        assert!(!target.exists());
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_passed_directory_replaces_the_path() {
        let path = directory("passed");
        fs::create_dir(&path).unwrap();
        let passed: PassedFiles = [(5, File::open(&path).unwrap().into())]
            .into_iter()
            .collect();
        let files = open_snapshot_files(Path::new("/dev/fd/5"), &disks(), &passed);
        assert!(files.unwrap().is_some());
        assert!(path.join("state").exists());
        fs::remove_dir_all(path).unwrap();
    }
}
