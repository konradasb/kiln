//! Root directory of a jailed process.
//!
//! The process enters the directory first and populates it afterwards. An earlier VM may have left
//! symbolic links in it. From inside, these cannot lead root to a file of the host.

use std::ffi::CStr;
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt, lchown};
use std::path::{self, Path};

use rustix::fs::{CWD, Dev, FileType, Mode, StatVfsMountFlags, mknodat, statvfs};
use rustix::mount::{
    MountFlags, MountPropagationFlags, UnmountFlags, mount, mount_bind_recursive, mount_change,
    mount_remount, unmount,
};
use rustix::process::{chdir, pivot_root};

use crate::{JailError, JailUser};

/// The device nodes that a VM may need. Devices that the host lacks are skipped, and Kiln reports
/// them when a VM needs them.
const DEVICES: [&str; 4] = [
    // For the vCPUs.
    "/dev/kvm",
    // For tap devices.
    "/dev/net/tun",
    // For network cards that the host kernel serves.
    "/dev/vhost-net",
    // For running a guest before all of its memory is loaded. An unprivileged process has no other
    // way to handle page faults of the kernel.
    "/dev/userfaultfd",
];

/// The mount point of the process file system.
const PROCESSES: &str = "/proc";

/// The options of the process file system. It contains only the processes that the reader may
/// trace, and no other files of the kernel.
const ONLY_THIS_PROCESS: &CStr = c"hidepid=ptraceable,subset=pid";

/// The mode of parent directories.
const PASSAGE: u32 = 0o755;

/// The mode of the writable directory.
const PRIVATE: u32 = 0o700;

/// A character device of the host.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HostDevice {
    /// The path, which is the same on the host and in the jail.
    path: &'static str,
    /// The device number.
    number: Dev,
}

/// Returns the devices of this host that a VM may need.
pub(crate) fn host_devices() -> Vec<HostDevice> {
    let devices = DEVICES.iter().filter_map(|path| {
        let number = character_device(Path::new(path))?;
        Some(HostDevice { path, number })
    });
    devices.collect()
}

/// Returns the number of a character device, or `None` if the path is no such device.
pub(crate) fn character_device(path: &Path) -> Option<Dev> {
    let file = fs::metadata(path).ok()?;
    file.file_type().is_char_device().then(|| file.rdev())
}

/// Makes a directory the root of this process, which must be in its own mount namespace. The old
/// root is unmounted.
pub(crate) fn enter(root: &Path) -> Result<(), JailError> {
    let refused = |action| {
        move |source: rustix::io::Errno| JailError::Root {
            action,
            path: root.to_owned(),
            source: source.into(),
        }
    };
    // Mounts in the jail do not propagate to the host. Later mounts of the host in the directory do
    // propagate to the jail.
    mount_change(
        "/",
        MountPropagationFlags::DOWNSTREAM | MountPropagationFlags::REC,
    )
    .map_err(refused("stop the propagation of mounts from"))?;
    // After the mount, `.` would still be the directory below it.
    let root = &path::absolute(root).map_err(|source| JailError::Root {
        action: "find",
        path: root.to_owned(),
        source,
    })?;
    // `pivot_root` requires a mount point.
    mount_bind_recursive(root, root).map_err(refused("mount"))?;
    // Without `nodev`, device nodes work even if the original mount forbids them, as that of `/run`
    // does. With `noexec`, no file in the directory can be executed.
    let mut flags = MountFlags::BIND | MountFlags::NOSUID | MountFlags::NOEXEC;
    let mounted = statvfs(root).map_err(refused("read the mount flags of"))?;
    if mounted.f_flag.contains(StatVfsMountFlags::RDONLY) {
        flags |= MountFlags::RDONLY;
    }
    mount_remount(root, flags, c"").map_err(refused("mount"))?;
    chdir(root).map_err(refused("change the directory to"))?;
    // With the same path twice, the old root is mounted on top of the new one and can be unmounted
    // there. The directory therefore needs no mount point for the old root.
    pivot_root(".", ".").map_err(refused("change the root to"))?;
    unmount(".", UnmountFlags::DETACH).map_err(refused("unmount the old root from"))?;
    chdir("/").map_err(refused("change the directory to"))
}

/// Adds the device nodes and the writable directory that a VM needs. Existing files stay as they
/// are, except for outdated device nodes.
pub(crate) fn fill(
    devices: &[HostDevice],
    writable_directory: &Path,
    user: JailUser,
) -> Result<(), JailError> {
    for device in devices {
        let path = Path::new(device.path);
        if let Some(directory) = path.parent() {
            make_directories(directory)?;
        }
        make_device(path, device.number, user)?;
    }
    if let Some(parent) = writable_directory.parent() {
        make_directories(parent)?;
    }
    if make_directory(writable_directory, PRIVATE)? {
        give(writable_directory, user)?;
    }
    Ok(())
}

/// Creates the node of a character device for the user of the jail.
///
/// The directory can contain a node of an earlier jail, which had another user or existed before
/// the last boot. The kernel assigns some device numbers at boot, such as that of
/// `/dev/userfaultfd`. Such a node is replaced. A file that is not a character device stays as it
/// is.
fn make_device(path: &Path, number: Dev, user: JailUser) -> Result<(), JailError> {
    if let Ok(existing) = fs::symlink_metadata(path) {
        let is_same_device = existing.rdev() == number;
        let is_owned = (existing.uid(), existing.gid()) == (user.user_id, user.group_id);
        if !existing.file_type().is_char_device() || (is_same_device && is_owned) {
            return Ok(());
        }
        match fs::remove_file(path) {
            Ok(()) => {}
            // The node cannot be replaced if the root is read-only, or if the node is a mount
            // point. Its creator is then responsible for the permissions.
            Err(_) if is_same_device => return Ok(()),
            Err(source) => return Err(refused("replace the device", path, source)),
        }
    }
    let rights = Mode::RUSR | Mode::WUSR;
    let result = mknodat(CWD, path, FileType::CharacterDevice, rights, number);
    if is_new(result.map_err(Into::into), "create the device", path)? {
        give(path, user)?;
    }
    Ok(())
}

/// Mounts a read-only process file system that contains only this process.
///
/// Kiln reads its own page table there, which shows the pages that a guest has used. A read-only
/// root without the directory stays as it is. Snapshots then read all of the guest memory, and no
/// working set can be recorded.
pub(crate) fn mount_processes() -> Result<(), JailError> {
    let path = Path::new(PROCESSES);
    match make_directory(path, PASSAGE) {
        Err(JailError::Root { source, .. })
            if source.kind() == io::ErrorKind::ReadOnlyFilesystem =>
        {
            return Ok(());
        }
        result => result?,
    };
    let flags = MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV | MountFlags::NOEXEC;
    mount("proc", path, "proc", flags, ONLY_THIS_PROCESS)
        .map_err(|error| refused("mount the process file system on", path, error.into()))
}

/// Creates a directory and its parents if they are missing. Root owns them.
pub(crate) fn make_directories(path: &Path) -> Result<(), JailError> {
    if let Some(parent) = path.parent() {
        make_directories(parent)?;
    }
    make_directory(path, PASSAGE).map(drop)
}

/// Creates a directory. Returns whether it is new.
fn make_directory(path: &Path, mode: u32) -> Result<bool, JailError> {
    let result = DirBuilder::new().mode(mode).create(path);
    let is_new = is_new(result, "create the directory", path)?;
    if is_new {
        // The umask of the caller may have removed permissions.
        fs::set_permissions(path, Permissions::from_mode(mode))
            .map_err(|source| refused("change the mode of", path, source))?;
    }
    Ok(is_new)
}

/// Returns whether a file was created, or `false` if it already existed.
fn is_new(result: io::Result<()>, action: &'static str, path: &Path) -> Result<bool, JailError> {
    match result {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        // A read-only root can already contain everything.
        Err(_) if path.exists() => Ok(false),
        Err(source) => Err(refused(action, path, source)),
    }
}

/// Changes the owner of a file or directory to the user of the jail.
pub(crate) fn give(path: &Path, user: JailUser) -> Result<(), JailError> {
    lchown(path, Some(user.user_id), Some(user.group_id))
        .map_err(|source| refused("change the owner of", path, source))
}

/// Returns the error for an operation in the jail that the host refused.
pub(crate) fn refused(action: &'static str, path: &Path, source: io::Error) -> JailError {
    JailError::Root {
        action,
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use kiln_test_files::TestDirectory;
    use nix::sched::{CloneFlags, unshare};
    use rustix::fs::makedev;
    use rustix::process::umask;

    use super::*;

    /// The user of the jail.
    const USER: JailUser = JailUser {
        user_id: 61_234,
        group_id: 61_235,
    };

    #[test]
    fn the_umask_does_not_affect_the_modes_of_directories() {
        let root = TestDirectory::new("umask");
        let (parent, private) = (root.join("parent"), root.join("private"));
        thread::scope(|scope| {
            scope.spawn(|| {
                // Without this call, the umask would change for all threads.
                unshare(CloneFlags::CLONE_FS).unwrap();
                umask(Mode::from_raw_mode(0o777));
                make_directories(&parent.join("child")).unwrap();
                assert!(make_directory(&private, PRIVATE).unwrap());
            });
        });
        let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o777;
        assert_eq!(mode(&parent), 0o755);
        assert_eq!(mode(&parent.join("child")), 0o755);
        assert_eq!(mode(&private), 0o700);
    }

    #[test]
    #[ignore = "needs root"]
    fn a_read_only_root_stays_read_only() {
        let root = TestDirectory::new("read-only");
        let path = root.join("root");
        fs::create_dir(&path).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                // The mounts and the root directory of the other threads do not change.
                unshare(CloneFlags::CLONE_NEWNS | CloneFlags::CLONE_FS).unwrap();
                let private = MountPropagationFlags::PRIVATE | MountPropagationFlags::REC;
                mount_change("/", private).unwrap();
                mount_bind_recursive(&path, &path).unwrap();
                mount_remount(&path, MountFlags::BIND | MountFlags::RDONLY, c"").unwrap();

                enter(&path).unwrap();
                let error = fs::create_dir("/new").unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::ReadOnlyFilesystem);
                // Without a mount point, the jail has no process file system.
                mount_processes().unwrap();
                assert_eq!(fs::read_dir("/").unwrap().count(), 0);
            });
        });
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "needs root"]
    fn an_outdated_device_node_is_replaced() {
        let root = TestDirectory::new("devices");
        let path = root.join("userfaultfd");
        let (old, new) = (makedev(10, 100), makedev(10, 101));
        let other_user = JailUser {
            user_id: 61_236,
            ..USER
        };
        for (number, user) in [(old, other_user), (old, USER), (new, USER), (new, USER)] {
            make_device(&path, number, user).unwrap();
            let node = fs::symlink_metadata(&path).unwrap();
            assert!(node.file_type().is_char_device());
            assert_eq!(node.rdev(), number);
            assert_eq!((node.uid(), node.gid()), (user.user_id, user.group_id));
            assert_eq!(node.mode() & 0o777, 0o600);
        }

        // Other files stay as they are.
        fs::remove_file(&path).unwrap();
        fs::write(&path, "content").unwrap();
        make_device(&path, new, USER).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "content");
    }
}
