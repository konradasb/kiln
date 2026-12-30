//! The root file system and the virtual filesystems.

use std::ffi::CStr;
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::mount::{MountFlags, mount, mount_move};
use rustix::process::chroot;

use super::{explain, unless_it_exists};

/// The root disk, which is always the first disk of the VM.
const ROOT_DISK: &str = "/dev/vda";

/// The mount point of the root disk in the initramfs.
const NEW_ROOT: &str = "/root";

/// The time for the kernel to find the root disk. A driver that is part of the kernel finds it
/// before the init process starts.
const DISK_TIMEOUT: Duration = Duration::from_secs(2);

/// The interval between two checks for the root disk.
const INTERVAL: Duration = Duration::from_millis(1);

/// A virtual filesystem.
struct VirtualFileSystem {
    /// The type.
    kind: &'static str,
    /// The mount point.
    target: &'static str,
    /// The flags.
    flags: MountFlags,
    /// The options.
    options: Option<&'static CStr>,
    /// Whether the guest needs it. A kernel can lack the others.
    necessity: Necessity,
}

/// Whether a guest needs a filesystem.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Necessity {
    /// The guest does not start without it.
    Required,
    /// Only some programs use it.
    Optional,
}

/// The flags of filesystems without programs and devices.
const PASSIVE: MountFlags = MountFlags::NOSUID
    .union(MountFlags::NODEV)
    .union(MountFlags::NOEXEC);

/// The virtual filesystems, in the order of the mounts. Containers have the same ones. `/run` and
/// `/tmp` are part of the root file system, because images store files there.
const FILE_SYSTEMS: [VirtualFileSystem; 7] = [
    VirtualFileSystem {
        kind: "proc",
        target: "/proc",
        flags: PASSIVE,
        options: None,
        necessity: Necessity::Required,
    },
    VirtualFileSystem {
        kind: "sysfs",
        target: "/sys",
        flags: PASSIVE,
        options: None,
        necessity: Necessity::Required,
    },
    VirtualFileSystem {
        kind: "devtmpfs",
        target: "/dev",
        flags: MountFlags::NOSUID,
        options: Some(c"mode=0755"),
        necessity: Necessity::Required,
    },
    VirtualFileSystem {
        kind: "devpts",
        target: "/dev/pts",
        flags: MountFlags::NOSUID.union(MountFlags::NOEXEC),
        // Group 5 is `tty` in all common distributions.
        options: Some(c"mode=0620,gid=5,ptmxmode=0666"),
        necessity: Necessity::Required,
    },
    VirtualFileSystem {
        kind: "tmpfs",
        target: "/dev/shm",
        flags: PASSIVE,
        options: Some(c"mode=1777"),
        necessity: Necessity::Required,
    },
    VirtualFileSystem {
        kind: "mqueue",
        target: "/dev/mqueue",
        flags: PASSIVE,
        options: None,
        necessity: Necessity::Optional,
    },
    VirtualFileSystem {
        kind: "cgroup2",
        target: "/sys/fs/cgroup",
        flags: PASSIVE,
        options: None,
        necessity: Necessity::Optional,
    },
];

/// The directories that an image can lack, with their permissions.
const DIRECTORIES: [(&str, u32); 3] = [("/etc", 0o755), ("/run", 0o755), ("/tmp", 0o1777)];

/// The links in `/dev`, which `udev` creates in other guests.
const LINKS: [(&str, &str); 4] = [
    ("/dev/fd", "/proc/self/fd"),
    ("/dev/stdin", "/proc/self/fd/0"),
    ("/dev/stdout", "/proc/self/fd/1"),
    ("/dev/stderr", "/proc/self/fd/2"),
];

/// Makes the root disk the root directory of this process and all later ones, and mounts the
/// virtual filesystems there.
pub(super) fn enter() -> io::Result<()> {
    mount("devtmpfs", "/dev", "devtmpfs", MountFlags::NOSUID, None)
        .map_err(|error| lacks(error, "mount /dev", "CONFIG_DEVTMPFS"))?;
    await_root_disk()?;
    mount_root_disk()?;
    // The initramfs is the root of the mount tree, and cannot be unmounted. The disk is therefore
    // mounted above it, and this process moves there.
    std::env::set_current_dir(NEW_ROOT)?;
    mount_move(".", "/")
        .and_then(|()| chroot("."))
        .map_err(|error| explain("change to the root disk", error))?;
    std::env::set_current_dir("/")?;
    for file_system in &FILE_SYSTEMS {
        file_system.mount()?;
    }
    for (path, mode) in DIRECTORIES {
        create_missing(Path::new(path), mode)
            .map_err(|error| explain(&format!("create {path}"), error))?;
    }
    for (path, target) in LINKS {
        unless_it_exists(symlink(target, path))?;
    }
    Ok(())
}

/// Creates a directory with these permissions, unless the image has something at this path. This
/// can also be a link whose target does not exist, which only some programs need.
fn create_missing(path: &Path, mode: u32) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => fs::set_permissions(path, Permissions::from_mode(mode)),
        Err(_) if fs::symlink_metadata(path).is_ok() => Ok(()),
        Err(error) => Err(error),
    }
}

/// Waits until the kernel has found the root disk.
fn await_root_disk() -> io::Result<()> {
    let started = Instant::now();
    while !Path::new(ROOT_DISK).exists() {
        if started.elapsed() > DISK_TIMEOUT {
            return Err(io::Error::other(format!(
                "the kernel has not found the root disk {ROOT_DISK}. It must contain the drivers \
                 for virtio disks (CONFIG_VIRTIO_PCI, CONFIG_VIRTIO_BLK)"
            )));
        }
        thread::sleep(INTERVAL);
    }
    Ok(())
}

/// Mounts the root disk in the initramfs. A disk that is read-only for the VM is mounted read-only.
fn mount_root_disk() -> io::Result<()> {
    let mount_with = |flags| mount(ROOT_DISK, NEW_ROOT, "ext4", flags, None);
    let mounted = match mount_with(MountFlags::empty()) {
        Err(Errno::ACCESS | Errno::ROFS) => mount_with(MountFlags::RDONLY),
        result => result,
    };
    mounted.map_err(|error| lacks(error, "mount the root disk", "CONFIG_EXT4_FS"))
}

/// Explains the error of a mount. If the kernel does not know the filesystem, names the missing
/// option.
fn lacks(error: Errno, action: &str, option: &str) -> io::Error {
    if error == Errno::NODEV {
        return io::Error::other(format!(
            "cannot {action}, because the kernel has no support for the filesystem ({option})"
        ));
    }
    explain(action, error)
}

impl VirtualFileSystem {
    /// Mounts the filesystem, and creates its mount point if the image has none.
    fn mount(&self) -> io::Result<()> {
        let Self { kind, target, .. } = self;
        let created = DirBuilder::new().mode(0o755).create(target);
        let mounted = unless_it_exists(created)
            .and_then(|()| Ok(mount(*kind, *target, *kind, self.flags, self.options)?));
        match mounted {
            Err(_) if self.necessity == Necessity::Optional => Ok(()),
            result => result.map_err(|error| explain(&format!("mount {target}"), error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use super::*;

    #[test]
    fn only_missing_directories_are_created() {
        let directory = env::temp_dir().join(format!("kiln-root-{}", process::id()));
        fs::create_dir(&directory).unwrap();
        let mode_of = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        let missing = directory.join("tmp");
        create_missing(&missing, 0o1777).unwrap();
        assert_eq!(mode_of(&missing), 0o1777);
        create_missing(&missing, 0o755).unwrap();
        assert_eq!(mode_of(&missing), 0o1777);
        // A link without a target remains.
        let link = directory.join("run");
        symlink("absent", &link).unwrap();
        create_missing(&link, 0o755).unwrap();
        assert!(!link.exists());
        create_missing(&directory.join("absent/etc"), 0o755).unwrap_err();
        fs::remove_dir_all(&directory).unwrap();
    }
}
