//! Tests of the confinement of a file server to its directory on macOS, and of the flags of a
//! directory that a client passes to a VM.
//!
//! The confinement applies to a whole process and cannot be removed. Each test therefore runs in a
//! fork of the test program.
#![cfg(target_os = "macos")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "`fork` is unsafe")]

use std::fs::{self, File};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use kiln_confinement::{Confinement, FileAccess, ThreadKind};
use kiln_test_files::TestDirectory;
use rustix::fs::{
    AtFlags, Mode, OFlags, RenameFlags, fchmod, fcntl_fullfsync, fcntl_getfl, fcntl_setfl, linkat,
    mkdirat, mkfifoat, openat, readlinkat, renameat_with, statat, symlinkat, unlinkat,
};
use rustix::io::Errno;
use rustix::process::{WaitOptions, WaitStatus, waitpid};

/// Runs a test in a new process, which can confine itself.
fn in_other_process(test: impl FnOnce()) {
    // SAFETY: the allocator of the tests supports forks, and the child uses no value of another
    // thread. All files of the test are open in the child too, because it opens them itself.
    let child = unsafe {
        kiln_fork::fork(&[], || {
            test();
            0
        })
    };
    let (_, status) = waitpid(Some(child.unwrap()), WaitOptions::empty())
        .unwrap()
        .unwrap();
    assert_eq!(WaitStatus::exit_status(status), Some(0));
}

/// Returns a directory with a shared directory and a secret file next to it.
fn files() -> TestDirectory {
    let directory = TestDirectory::new("file-server");
    fs::write(directory.join("secret"), "content").unwrap();
    fs::create_dir(directory.join("shared")).unwrap();
    // The name of this directory starts with that of the shared one.
    fs::create_dir(directory.join("shared-not")).unwrap();
    fs::write(directory.join("shared-not/secret"), "content").unwrap();
    fs::write(directory.join("shared/file"), "content").unwrap();
    symlink("../secret", directory.join("shared/link")).unwrap();
    directory
}

/// Confines this process to a shared directory.
fn confine(shared: &File, access: FileAccess) {
    let confinement = Confinement::new(ThreadKind::FileServer).unwrap();
    let confinement = confinement.allow_files(access, shared.as_fd()).unwrap();
    confinement.apply().unwrap();
}

/// Attempts to leave the shared directory by all means of a compromised server, which can also have
/// a descriptor of the directory around it.
fn attempts(shared: &File, around: &File, path: &Path) -> Vec<(&'static str, Result<(), Errno>)> {
    let read = OFlags::RDONLY;
    let none = Mode::empty();
    let flags = RenameFlags::empty();
    let error_of = |result: io::Result<()>| {
        result.map_err(|error| Errno::from_io_error(&error).unwrap_or(Errno::IO))
    };
    vec![
        (
            "a path",
            error_of(File::open(path.join("secret")).map(drop)),
        ),
        (
            "a system file",
            error_of(File::open("/etc/hosts").map(drop)),
        ),
        (
            "the parent",
            openat(shared, "../secret", read, none).map(drop),
        ),
        (
            "a similar name",
            openat(shared, "../shared-not/secret", read, none).map(drop),
        ),
        (
            "a symbolic link",
            openat(shared, "link", read, none).map(drop),
        ),
        (
            "another directory",
            openat(around, "secret", read, none).map(drop),
        ),
        (
            "attributes",
            statat(shared, "../secret", AtFlags::empty()).map(drop),
        ),
        (
            "a new file",
            openat(
                shared,
                "../new",
                OFlags::CREATE | OFlags::WRONLY,
                Mode::RUSR,
            )
            .map(drop),
        ),
        (
            "a rename to the outside",
            renameat_with(shared, "file", around, "file", flags),
        ),
        (
            "a rename to the inside",
            renameat_with(around, "secret", shared, "secret", flags),
        ),
        (
            "a link to the inside",
            linkat(around, "secret", shared, "secret", AtFlags::empty()),
        ),
        (
            "a link to the outside",
            linkat(shared, "file", around, "file", AtFlags::empty()),
        ),
        ("a removal", unlinkat(around, "secret", AtFlags::empty())),
        (
            "a program",
            error_of(Command::new("/usr/bin/true").status().map(drop)),
        ),
    ]
}

#[test]
fn a_file_server_cannot_leave_its_directory() {
    let directory = files();
    for access in [FileAccess::ReadOnly, FileAccess::ReadWrite] {
        in_other_process(|| {
            let around = File::open(&*directory).unwrap();
            let shared = File::open(directory.join("shared")).unwrap();
            confine(&shared, access);
            for (attempt, result) in attempts(&shared, &around, &directory) {
                assert_eq!(result, Err(Errno::PERM), "{attempt}");
            }
        });
    }
    assert_eq!(fs::read(directory.join("secret")).unwrap(), b"content");
}

/// This shows that the attempts fail because of the confinement.
#[test]
fn a_process_without_rules_can_leave_the_directory() {
    let directory = files();
    let around = File::open(&*directory).unwrap();
    let shared = File::open(directory.join("shared")).unwrap();
    // The later ones depend on the files that the earlier ones have moved.
    let results = attempts(&shared, &around, &directory);
    for (attempt, result) in results.into_iter().take(9) {
        assert_eq!(result, Ok(()), "{attempt}");
    }
}

#[test]
fn a_file_server_can_change_its_directory() {
    let directory = files();
    in_other_process(|| {
        let shared = File::open(directory.join("shared")).unwrap();
        confine(&shared, FileAccess::ReadWrite);
        let flags = OFlags::CREATE | OFlags::RDWR;
        let file = openat(&shared, "new", flags, Mode::RWXU).unwrap();
        rustix::io::write(&file, b"content").unwrap();
        fcntl_fullfsync(&file).unwrap();
        fchmod(&file, Mode::RUSR).unwrap();
        mkdirat(&shared, "directory", Mode::RWXU).unwrap();
        mkfifoat(&shared, "fifo", Mode::RWXU).unwrap();
        symlinkat("/etc/hosts", &shared, "other").unwrap();
        let target = readlinkat(&shared, "other", []).unwrap();
        assert_eq!(&*target, c"/etc/hosts");
        linkat(&shared, "new", &shared, "directory/new", AtFlags::empty()).unwrap();
        renameat_with(&shared, "new", &shared, "file", RenameFlags::EXCHANGE).unwrap();
        unlinkat(&shared, "new", AtFlags::empty()).unwrap();
        statat(&shared, "directory/new", AtFlags::empty()).unwrap();
    });
    assert_eq!(fs::read(directory.join("shared/file")).unwrap(), b"content");
}

#[test]
fn a_file_server_without_write_access_changes_nothing() {
    let directory = files();
    in_other_process(|| {
        let shared = File::open(directory.join("shared")).unwrap();
        confine(&shared, FileAccess::ReadOnly);
        let file = openat(&shared, "file", OFlags::RDONLY, Mode::empty()).unwrap();
        assert_eq!(fchmod(&file, Mode::RWXU), Err(Errno::PERM));
        let writable = openat(&shared, "file", OFlags::RDWR, Mode::empty());
        assert_eq!(writable.unwrap_err(), Errno::PERM);
        let removed = unlinkat(&shared, "file", AtFlags::empty());
        assert_eq!(removed, Err(Errno::PERM));
    });
}

/// The flag `O_APPEND` of a directory shows that the client allows the guest to write to it.
#[test]
fn a_vm_cannot_change_the_flags_of_a_directory() {
    let directory = files();
    for kind in [ThreadKind::HotplugControl, ThreadKind::ForkingControl] {
        in_other_process(|| {
            let shared = File::open(directory.join("shared")).unwrap();
            Confinement::new(kind).unwrap().apply().unwrap();
            let flags = fcntl_getfl(&shared).unwrap();
            let changed = fcntl_setfl(&shared, flags | OFlags::APPEND);
            assert_eq!(changed, Err(Errno::PERM));
            assert_eq!(fcntl_getfl(&shared).unwrap(), flags);
        });
    }
}

#[test]
fn a_removed_directory_cannot_be_served() {
    let directory = files();
    let path = directory.join("shared-not");
    let removed = File::open(&path).unwrap();
    fs::remove_dir_all(&path).unwrap();
    let error_for = |directory: &File| {
        let confinement = Confinement::new(ThreadKind::FileServer).unwrap();
        let result = confinement.allow_files(FileAccess::ReadOnly, directory.as_fd());
        result.err().map(|error| error.to_string())
    };
    let error = error_for(&removed).unwrap();
    assert!(error.contains("does not know the path"), "{error}");
    // The rule must not refer to another directory that has the path now.
    fs::create_dir(&path).unwrap();
    assert!(error_for(&removed).is_some());
    let moved = File::open(&path).unwrap();
    fs::rename(&path, directory.join("moved")).unwrap();
    assert_eq!(error_for(&moved), None);
}
