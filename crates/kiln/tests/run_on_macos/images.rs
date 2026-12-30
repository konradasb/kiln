//! Tests of VMs from container images.
//!
//! They also need the guest agent for aarch64, which `cargo xtask guest` compiles.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use kiln_lab_files::{lab_image_layer, lab_kernel, run_program, wait_until};
use kiln_oci_image::verification::MemoryImage;
use kiln_registry::verification::{TestRegistry, serve_image};

use super::{Host, refusal};

/// The guest agent, which this workspace compiles.
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../target/aarch64-unknown-linux-musl/release/kiln-agent"
);

/// A program that prints a line, and ends with code 4 when it is stopped.
const SERVICE: &str = "trap 'echo STOPPED; exit 4' TERM; echo READY; \
    while true; do busybox usleep 10000; done";

/// Starts a registry with an image that contains `BusyBox`. Returns the name of the image too.
fn registry() -> (TestRegistry, String) {
    let image = MemoryImage::new(&[fs::read(lab_image_layer()).unwrap()]);
    let registry = TestRegistry::start(move |request| serve_image(&image, request));
    let name = format!("{}/app:1", registry.host());
    (registry, name)
}

/// Returns a command with the files that a VM from a container image needs.
fn kiln(host: &Host, arguments: &[&str]) -> Command {
    assert!(
        Path::new(AGENT).exists(),
        "`cargo xtask guest` creates {AGENT}"
    );
    let mut command = host.kiln(arguments);
    command.env("KILN_AGENT", AGENT);
    command.env("KILN_KERNEL", lab_kernel());
    command.env("DOCKER_CONFIG", &*host.directory);
    command
}

/// Runs a command, and returns its exit code, its output and its messages.
fn outcome(host: &Host, arguments: &[&str]) -> (Option<i32>, String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = run_program(&mut kiln(host, arguments)).unwrap();
    let [output, messages] = [stdout, stderr].map(|text| String::from_utf8(text).unwrap());
    (status.code(), output, messages)
}

/// Returns the expected outcome of a command.
fn expected(code: i32, output: &str, messages: &str) -> (Option<i32>, String, String) {
    (Some(code), output.to_owned(), messages.to_owned())
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_missing_image_is_pulled_before_its_program_runs() {
    let host = Host::new();
    let (registry, image) = registry();
    let first = outcome(&host, &["run", &image, "echo", "from the registry"]);
    assert_eq!(first, expected(0, "from the registry\n", ""));

    let requests = registry.requests().len();
    let script = "echo output; echo error >&2; exit 7";
    // A guest that does not power off would add a warning to the messages.
    let second = outcome(&host, &["run", &image, "sh", "-c", script]);
    assert_eq!(second, expected(7, "output\n", "error\n"));
    assert_eq!(registry.requests().len(), requests);
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_program_of_an_image_uses_a_shared_directory() {
    let host = Host::new();
    let (_registry, image) = registry();
    let shared = host.directory.join("shared");
    fs::create_dir(&shared).unwrap();
    fs::write(shared.join("input"), "of the host\n").unwrap();
    let script = "busybox mkdir /shared && busybox mount -t virtiofs share0 /shared && \
        cat /shared/input && echo of the guest > /shared/output";
    let arguments = ["run", "--share=path=shared", &image, "sh", "-c", script];
    assert_eq!(outcome(&host, &arguments), expected(0, "of the host\n", ""));
    let output = fs::read_to_string(shared.join("output")).unwrap();
    assert_eq!(output, "of the guest\n");
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_background_vm_runs_the_program_of_its_image() {
    let host = Host::new();
    let (_registry, image) = registry();
    let start = ["run", "--detach", "--name=web", &image, "sh", "-c", SERVICE];
    assert_eq!(outcome(&host, &start), expected(0, "web\n", ""));
    wait_until("the program starts", || {
        host.output_of(&["logs", "web"]) == "READY\n"
    });
    let inside = outcome(&host, &["exec", "web", "--", "echo", "inside"]);
    assert_eq!(inside, expected(0, "inside\n", ""));

    let removal = run_program(&mut host.kiln(&["image", "remove", &image])).unwrap();
    let message = refusal(&removal);
    assert!(message.contains("web"), "{message}");

    host.output_of(&["stop", "web"]);
    assert_eq!(host.output_of(&["logs", "web"]), "READY\nSTOPPED\n");
    assert!(host.output_of(&["ps"]).contains("stopped (exit code 4)"));
    host.output_of(&["rm", "web"]);
    host.output_of(&["image", "remove", &image]);
    let remaining = fs::read_dir(host.directory.join("images")).unwrap();
    let remaining = remaining.map(|entry| entry.unwrap().path());
    let disks = remaining.filter(|path| path.extension() == Some(OsStr::new("ext4")));
    assert_eq!(disks.count(), 0);
}
