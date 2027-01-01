//! Tests of the Landlock rules without the filter, which would kill the process first.

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::PathBuf;
use std::process;
use std::thread;

use kiln_test_files::TestDirectory;

use super::*;

/// A directory that is removed on drop.
struct Scratch(TestDirectory);

impl Scratch {
    fn new(name: &str) -> Self {
        Self(TestDirectory::new(name))
    }

    /// Creates a directory that contains a file and an empty directory.
    fn filled(&self, name: &str) -> PathBuf {
        let directory = self.0.join(name);
        fs::create_dir_all(directory.join("directory")).unwrap();
        fs::write(directory.join("file"), "text").unwrap();
        directory
    }
}

/// Runs an action in a thread with these rules.
fn within<T: Send>(rules: &PathRules, action: impl FnOnce() -> T + Send) -> T {
    thread::scope(|scope| {
        let confined = scope.spawn(|| {
            assert_ne!(rules.apply().unwrap(), PathRulesSupport::Missing);
            action()
        });
        confined.join().unwrap()
    })
}

#[test]
fn nothing_is_allowed_without_a_rule() {
    let scratch = Scratch::new("nothing");
    let directory = scratch.filled("some");
    let file = directory.join("file");
    let mut open = File::open(&file).unwrap();
    within(&PathRules::new(Connections::None).unwrap(), || {
        let refused = [
            File::open(&file).map(drop),
            File::create(directory.join("new")).map(drop),
            fs::read_dir(&directory).map(drop),
            fs::remove_file(&file),
            fs::remove_dir(directory.join("directory")),
            fs::rename(&file, directory.join("new")),
        ];
        for result in refused {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
        }
        // Files that were already open stay readable.
        let mut text = String::new();
        open.read_to_string(&mut text).unwrap();
        assert_eq!(text, "text");
    });
    // The rules apply only to that thread.
    fs::remove_file(&file).unwrap();
}

#[test]
fn only_what_a_rule_names_can_be_removed() {
    let scratch = Scratch::new("removal");
    let (own, other) = (scratch.filled("own"), scratch.filled("other"));
    let removes = |path: &Path| {
        if path.is_dir() {
            fs::remove_dir(path).is_ok()
        } else {
            fs::remove_file(path).is_ok()
        }
    };
    let rules = PathRules::new(Connections::None).unwrap();
    let rules = rules.allow_removal(Removal::Files, &own).unwrap();
    within(&rules, || {
        assert!(removes(&own.join("file")));
        assert!(!removes(&own.join("directory")));
        assert!(!removes(&other.join("file")));
    });
    let rules = PathRules::new(Connections::None).unwrap();
    let rules = rules.allow_removal(Removal::Directories, &own).unwrap();
    within(&rules, || {
        assert!(removes(&own.join("directory")));
        assert!(!removes(&other.join("directory")));
        assert!(!removes(&other.join("file")));
    });
    let missing = scratch.0.join("missing");
    let error = rules.allow_removal(Removal::Files, &missing).unwrap_err();
    assert!(
        matches!(&error, ConfinementError::Directory { path, .. } if *path == missing),
        "{error:?}"
    );
}

#[test]
#[ignore = "needs a lab host"]
fn only_the_port_of_a_rule_accepts_a_connection() {
    let listen = || TcpListener::bind("127.0.0.1:0").unwrap();
    let (allowed, other) = (listen(), listen());
    let address = |listener: &TcpListener| listener.local_addr().unwrap();
    let rules = PathRules::new(Connections::None).unwrap();
    let rules = rules.allow_connections(address(&allowed).port()).unwrap();
    within(&rules, || {
        TcpStream::connect(address(&allowed)).unwrap();
        let error = TcpStream::connect(address(&other)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    });
}

#[test]
#[ignore = "needs a lab host"]
fn a_download_connects_to_every_port_and_listens_on_none() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    within(&PathRules::new(Connections::AnyPort).unwrap(), || {
        TcpStream::connect(address).unwrap();
        let error = TcpListener::bind("127.0.0.1:0").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    });
}

#[test]
fn a_rule_can_name_one_file() {
    let scratch = Scratch::new("file");
    let directory = scratch.filled("some");
    let (file, other) = (directory.join("file"), directory.join("other"));
    fs::write(&other, "text").unwrap();
    let open = File::open(&file).unwrap();
    let rules = PathRules::new(Connections::None).unwrap();
    let rules = rules.allow_files(FileAccess::SingleFile, open.as_fd());
    within(&rules.unwrap(), || {
        assert_eq!(fs::read_to_string(&file).unwrap(), "text");
        for refused in [File::open(&other), File::create(&file)] {
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::PermissionDenied);
        }
    });
}

#[test]
fn a_vm_warns_once_about_a_host_without_landlock() {
    let missing = PathRulesSupport::Missing;
    assert_eq!(level_of(missing, ThreadKind::Control), Some(Level::Warn));
    assert_eq!(level_of(missing, ThreadKind::Vcpu), Some(Level::Debug));
    let partial = level_of(PathRulesSupport::Partial, ThreadKind::Control);
    assert_eq!(partial, Some(Level::Debug));
    assert_eq!(level_of(PathRulesSupport::Full, ThreadKind::Control), None);
}

#[test]
#[ignore = "needs a lab host"]
fn a_socket_without_a_path_is_out_of_reach() {
    assert_eq!(path_rules_support(), PathRulesSupport::Full);
    // The applied rules have the same status.
    let applied = thread::spawn(|| PathRules::new(Connections::None).unwrap().apply().unwrap());
    assert_eq!(applied.join().unwrap(), path_rules_support());
    let scratch = Scratch::new("sockets");
    let name = format!("kiln-test-{}", process::id());
    let name = SocketAddr::from_abstract_name(name).unwrap();
    let _abstract = UnixListener::bind_addr(&name).unwrap();
    let path = scratch.0.join("socket");
    let _with_path = UnixListener::bind(&path).unwrap();
    UnixStream::connect_addr(&name).unwrap();
    within(&PathRules::new(Connections::None).unwrap(), || {
        let error = UnixStream::connect_addr(&name).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        // The vsock device requires sockets with a path.
        UnixStream::connect(&path).unwrap();
    });
}
