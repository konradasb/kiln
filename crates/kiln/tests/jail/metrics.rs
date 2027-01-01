//! Tests of `kiln metrics` for jailed VMs.

use std::process::Command;

use kiln_lab_files::{kiln_program, run_program};

use super::{Jailed, Root, ask, request};

/// Returns the metrics of the VM in a jail.
fn metrics(root: &Root) -> String {
    let mut command = Command::new(kiln_program());
    let socket = format!("web={}", root.api().display());
    command.args(["metrics", "--socket", &socket]);
    let output = run_program(&mut command).unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn the_metrics_show_the_end_of_a_jailed_process() {
    let root = Root::new();
    let jailed = Jailed::start(&root, &mut root.jail());
    let body = request("busybox sleep 60").to_string();
    let vm = ask(&root.api(), "POST", "/v1/vms", &body);
    assert_eq!(vm["state"], "running", "{vm}");
    let running = metrics(&root);
    for line in [
        "kiln_vm_process_responding{vm=\"web\"} 1",
        "kiln_vm_state{vm=\"web\",state=\"running\"} 1",
    ] {
        assert!(running.lines().any(|actual| actual == line), "{running}");
    }

    // The killed process leaves its socket.
    jailed.end();
    let killed = metrics(&root);
    assert!(
        killed.contains("kiln_vm_stop_reason{vm=\"web\",reason=\"failed\"} 1"),
        "{killed}"
    );
}
