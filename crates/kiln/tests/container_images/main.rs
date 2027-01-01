//! Integration tests of `kiln image`. They need no guest.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod pulls;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use kiln_lab_files::{end_of, kiln_program, output_of, run_program, wait_until};
use kiln_oci_image::Digest;
use kiln_oci_image::verification::{ArchiveWriter, Header, docker_archive};
use kiln_test_files::TestDirectory;
use nix::sys::signal::{SigHandler, Signal as NixSignal, signal};
use rustix::process::Signal;
use serde_json::Value;

/// The time limit for a message of another thread.
const DEADLINE: Duration = Duration::from_secs(60);

/// Returns the path of the program. No lab prepares one for a Mac, where the tests use their own
/// build.
fn program() -> PathBuf {
    if cfg!(target_os = "macos") {
        env!("CARGO_BIN_EXE_kiln").into()
    } else {
        kiln_program()
    }
}

/// A user with a store for images. Both are removed at the end of the test.
struct User(TestDirectory);

impl User {
    /// Creates a user with an empty directory.
    fn new() -> Self {
        Self(TestDirectory::new("container-images"))
    }

    /// Returns a `kiln image` command.
    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(program());
        command.arg("image").args(arguments).current_dir(&self.0);
        command.env("KILN_IMAGES", "images");
        command.env("XDG_RUNTIME_DIR", &*self.0);
        command.env("DOCKER_CONFIG", &*self.0);
        command.stdin(Stdio::null());
        command
    }

    /// Runs a command that must succeed, and returns its output.
    fn image(&self, arguments: &[&str]) -> String {
        text(&run_program(&mut self.command(arguments)).unwrap())
    }

    /// Runs a command that must fail with this exit code and this text.
    fn expect_failure(&self, arguments: &[&str], code: i32, text: &str) {
        let output = run_program(&mut self.command(arguments)).unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(code), "{error}");
        assert!(error.contains(text), "{error}");
    }

    /// Returns the images.
    fn list(&self) -> Vec<Value> {
        let list = self.image(&["list", "--output", "json"]);
        let mut list: Value = serde_json::from_str(&list).unwrap();
        serde_json::from_value(list["images"].take()).unwrap()
    }

    /// Writes an archive with an image of one file.
    fn write_archive(&self, path: &str, name: &str, content: &[u8]) {
        let mut writer = ArchiveWriter::default();
        let header = Header {
            path: b"file",
            ..Header::default()
        };
        writer.add(&header, content);
        let layer = writer.finish();
        let digest = Digest::of(&layer);
        let archive = docker_archive(name, &[layer], &[digest]);
        fs::write(self.0.join(path), archive).unwrap();
    }

    /// Returns the names of all files in the store except those of the locks.
    fn files(&self) -> Vec<String> {
        let entries = fs::read_dir(self.0.join("images")).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names.filter(|name| !name.starts_with("lock")).collect()
    }
}

impl Drop for User {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Returns the start of a disk. The rest is free space of several gigabytes.
fn start_of(disk: &str) -> Vec<u8> {
    let mut start = Vec::new();
    let disk = File::open(disk).unwrap();
    disk.take(16 << 20).read_to_end(&mut start).unwrap();
    start
}

/// Returns the output of a successful command.
fn text(output: &Output) -> String {
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn an_image_is_imported_listed_and_removed() {
    let user = User::new();
    assert_eq!(user.list(), [Value::Null; 0]);
    user.write_archive("one.tar", "app:1", b"one");
    assert_eq!(user.image(&["import", "one.tar"]), "app:1\n");
    let [image] = &user.list()[..] else {
        panic!("{:?}", user.list());
    };
    assert_eq!(
        image["names"],
        serde_json::json!(["docker.io/library/app:1"])
    );
    let disk = start_of(image["disk"].as_str().unwrap());
    // The superblock of an ext4 filesystem has this number.
    assert_eq!(disk[1080..1082], [0x53, 0xef]);
    let digest = image["digest"].as_str().unwrap();
    let table = user.image(&["list"]);
    assert!(table.contains(&digest[7..19]), "{table}");

    let import = ["import", "--name", "localhost:5000/other", "one.tar"];
    assert_eq!(user.image(&import), "localhost:5000/other:latest\n");
    user.image(&["remove", "app:1"]);
    user.expect_failure(&["remove", "app:1"], 4, "KILN-E1101");
    user.image(&["remove", &digest[7..19]]);
    assert_eq!(user.list(), [Value::Null; 0]);
    assert_eq!(user.files(), ["names.json"]);

    // The same image gives the same disk.
    user.image(&["import", "one.tar"]);
    let again = start_of(user.list()[0]["disk"].as_str().unwrap());
    assert!(again == disk);
}

#[test]
#[ignore = "needs a lab host"]
fn a_damaged_image_is_reported_and_replaced() {
    let user = User::new();
    user.write_archive("one.tar", "app:1", b"one");
    let import_and_damage = || {
        user.image(&["import", "one.tar"]);
        assert_eq!(user.list().len(), 1);
        let disk = user.list()[0]["disk"].as_str().unwrap().to_owned();
        fs::write(PathBuf::from(disk).with_extension("json"), "").unwrap();
    };
    import_and_damage();
    let output = run_program(&mut user.command(&["list"])).unwrap();
    let warning = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{warning}");
    assert!(
        warning.contains("is damaged: pull or import it again"),
        "{warning}"
    );
    import_and_damage();
    user.image(&["remove", "app:1"]);
    assert_eq!(user.files(), ["names.json"]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_compressed_archive_is_read_from_a_pipe_or_a_file() {
    let user = User::new();
    user.write_archive("one.tar", "app:1", b"one");
    let archive = File::open(user.0.join("one.tar")).unwrap();
    let compressed = File::create(user.0.join("one.tar.gz")).unwrap();
    let mut gzip = Command::new("gzip");
    let status = gzip.stdin(archive).stdout(compressed).status();
    assert!(status.unwrap().success());
    assert_eq!(user.image(&["import", "one.tar.gz"]), "app:1\n");
    user.image(&["remove", "app:1"]);

    let mut import = user.command(&["import", "-"]);
    let mut import = import
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let content = fs::read(user.0.join("one.tar.gz")).unwrap();
    import.stdin.take().unwrap().write_all(&content).unwrap();
    assert_eq!(text(&output_of(import).unwrap()), "app:1\n");
}

#[test]
#[ignore = "needs a lab host"]
fn an_invalid_image_is_refused_and_leaves_no_files() {
    let user = User::new();
    user.expect_failure(&["import", "nothing.tar"], 1, "KILN-E1102");
    user.write_archive("one.tar", "app:1", b"SOME CONTENT");
    let mut archive = fs::read(user.0.join("one.tar")).unwrap();
    let content = archive.windows(12).position(|part| part == b"SOME CONTENT");
    archive[content.unwrap()] = b'X';
    fs::write(user.0.join("damaged.tar"), archive).unwrap();
    // The confined process finds this error.
    user.expect_failure(&["import", "damaged.tar"], 1, "layer 1 is damaged");
    assert_eq!(user.files(), [""; 0]);
    let other = format!("app@{}", Digest::of(b"another image"));
    user.expect_failure(
        &["import", "--name", &other, "one.tar"],
        1,
        "use a name without a digest",
    );
    user.expect_failure(
        &["import", "--select", "app:2", "one.tar"],
        1,
        "available: app:1",
    );
    user.expect_failure(
        &["import", "--name", "A b", "one.tar"],
        2,
        "is not the name of an image",
    );
}

/// The end of a command also ends its confined process.
#[test]
#[ignore = "needs a lab host"]
fn a_signal_ends_an_import_without_a_trace() {
    for signal in [Signal::INT, Signal::KILL] {
        let user = User::new();
        let mut import = user.command(&["import", "-"]);
        let mut import = import.stdin(Stdio::piped()).spawn().unwrap();
        let input = import.stdin.take().unwrap();
        wait_until("the lock", || user.0.join("images/lock").exists());
        // The confined process now waits for the archive.
        thread::sleep(Duration::from_millis(200));
        let mut kill = Command::new("kill");
        let kill = kill.args([format!("-{}", signal.as_raw()), import.id().to_string()]);
        assert!(kill.status().unwrap().success());
        assert_eq!(end_of(&mut import).unwrap().signal(), Some(signal.as_raw()));
        assert_eq!(user.files(), [""; 0]);
        // Without readers, a write fails.
        wait_until("the end of the confined process", || {
            (&input).write_all(b"content").is_err()
        });
    }
}

/// A program that ignores the end of its children passes this setting on to `kiln`.
#[test]
#[ignore = "needs a lab host"]
#[expect(unsafe_code, reason = "a function before `exec` is unsafe")]
fn a_parent_that_ignores_its_children_can_import_an_image() {
    let user = User::new();
    user.write_archive("one.tar", "app:1", b"one");
    let mut command = user.command(&["import", "one.tar"]);
    let ignore_children = || {
        // SAFETY: ignoring a signal installs no handler.
        unsafe { signal(NixSignal::SIGCHLD, SigHandler::SigIgn) }?;
        Ok(())
    };
    // SAFETY: the function only makes a system call, which is allowed after a fork.
    unsafe { command.pre_exec(ignore_children) };
    assert_eq!(text(&run_program(&mut command).unwrap()), "app:1\n");
}
