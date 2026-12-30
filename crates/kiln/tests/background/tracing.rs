//! Tests of the traces of background VMs.

use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kiln_lab_files::{output_of, wait_until};
use nix::sched::{CloneFlags, unshare};
use serde_json::Value;

use crate::user::{COUNT, Outcome, User};

/// The trace of the caller.
const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

/// The span of the caller.
const PARENT: &str = "00f067aa0ba902b7";

/// A user whose commands export their spans to a file.
struct TracedUser {
    user: User,
    file: String,
}

impl TracedUser {
    fn new() -> Self {
        let user = User::new();
        let file = user.directory.join("spans").to_str().unwrap().to_owned();
        Self { user, file }
    }

    /// Runs a command as a part of the trace of the caller. The command must succeed.
    fn run(&self, mut command: Command) {
        command.env(
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            format!("file://{}", self.file),
        );
        command.env("TRACEPARENT", format!("00-{TRACE}-{PARENT}-01"));
        let outcome = Outcome::of(command);
        assert_eq!(
            (outcome.code, &*outcome.error),
            (Some(0), ""),
            "{outcome:?}"
        );
    }

    fn kiln(&self, arguments: &[&str]) {
        self.run(self.user.command(arguments));
    }

    /// Returns all spans that have been exported.
    fn spans(&self) -> Vec<Value> {
        let text = fs::read_to_string(&self.file).unwrap_or_default();
        // The last line can be incomplete.
        let lines = text
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'));
        let documents = lines.map(|line| serde_json::from_str::<Value>(line).unwrap());
        let spans = documents.flat_map(|mut document| {
            let spans = document["resourceSpans"][0]["scopeSpans"][0]["spans"].take();
            spans.as_array().unwrap().clone()
        });
        spans.collect()
    }

    /// Waits for the span with this name for which a condition is true.
    fn wait_for_span(&self, name: &str, is_wanted: impl Fn(&Value) -> bool) -> Value {
        let mut found = None;
        wait_until(name, || {
            let mut spans = self.spans().into_iter();
            found = spans.find(|span| span["name"] == name && is_wanted(span));
            found.is_some()
        });
        found.unwrap()
    }

    /// Waits for the span with this name in another span.
    fn wait_for_child(&self, name: &str, parent: &Value) -> Value {
        self.wait_for_span(name, |span| span["parentSpanId"] == parent["spanId"])
    }
}

/// Returns whether a span has the attribute `kiln.vm.name` with this value.
fn is_of_vm(span: &Value, name: &str) -> bool {
    let attributes = span["attributes"].as_array().into_iter().flatten();
    let mut names = attributes.filter(|attribute| attribute["key"] == "kiln.vm.name");
    names.any(|attribute| attribute["value"]["stringValue"] == name)
}

#[test]
#[ignore = "needs a lab host"]
fn the_operations_of_a_vm_belong_to_the_trace_of_the_caller() {
    let traced = TracedUser::new();
    let user = &traced.user;
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    traced.run(user.script_command(&["run", "--detach"], "web", COUNT, &[]));
    user.wait_for_output("web", "COUNT 3\r\n");
    traced.kiln(&["snapshot", "create", "web", snapshot]);
    traced.kiln(&["pause", "web"]);
    // This command is not part of a trace, and its request must not be either.
    user.kiln(&["resume", "web"]);
    traced.kiln(&["rm", "--force", "web"]);

    let run = traced.wait_for_span("kiln run", |span| span["parentSpanId"] == PARENT);
    let create = traced.wait_for_child("POST /v1/vms", &run);
    let created = traced.wait_for_child("vm.create", &create);
    traced.wait_for_child("vm.assemble", &created);
    for name in ["vcpus.create", "boot_files.load", "vm.start"] {
        traced.wait_for_span(name, |span| span["traceId"] == TRACE);
    }
    let command = traced.wait_for_span("kiln snapshot", |_| true);
    let request = traced.wait_for_span("POST /v1/vms/{vm}/snapshots", |_| true);
    assert_eq!(request["parentSpanId"], command["spanId"]);
    traced.wait_for_child("snapshot.capture", &request);
    let write = traced.wait_for_span("snapshot.write", |_| true);
    traced.wait_for_child("snapshot.write_memory", &write);
    let pause = traced.wait_for_span("kiln pause", |_| true);
    let pause = traced.wait_for_child("POST /v1/vms/{vm}/pause", &pause);
    assert!(is_of_vm(&pause, "web"), "{pause}");
    traced.wait_for_child("vm.pause", &pause);
    traced.wait_for_span("kiln rm", |_| true);
    for span in traced.spans() {
        let resume = "POST /v1/vms/{vm}/resume";
        let is_of_caller = span["traceId"] == TRACE;
        assert!(
            is_of_caller || span["name"] == resume || span["name"] == "vm.resume",
            "{span}"
        );
        let time = |name: &str| span[name].as_str().unwrap().parse::<u64>().unwrap();
        assert!(
            time("startTimeUnixNano") <= time("endTimeUnixNano"),
            "{span}"
        );
    }
}

#[test]
#[ignore = "needs a lab host"]
fn the_parts_of_hotplug_have_spans() {
    // This thread and its child processes have a private network namespace as their host.
    unshare(CloneFlags::CLONE_NEWNET).unwrap();
    let tap = ["tuntap", "add", "tap1", "mode", "tap"];
    assert!(Command::new("ip").args(tap).status().unwrap().success());
    let traced = TracedUser::new();
    let user = &traced.user;
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    fs::write(path("image"), vec![0; 1 << 20]).unwrap();
    fs::create_dir(path("shared")).unwrap();
    let how = ["run", "--detach", "--set=lifecycle.hotplug=true"];
    traced.run(user.script_command(&how, "web", COUNT, &[]));
    // A guest that is still booting can miss a removal request.
    user.wait_for_output("web", "COUNT 3\r\n");
    let disk = format!("--disk=path={}", path("image"));
    let share = format!("--share={}", path("shared"));
    traced.kiln(&["device", "add", "web", &disk, "--net=tap1", &share]);
    traced.kiln(&["device", "rm", "web", "disk1", "--timeout=60"]);

    for kind in ["disks", "networks", "shares"] {
        let request = traced.wait_for_span(&format!("PUT /v1/vms/{{vm}}/{kind}/{{id}}"), |_| true);
        traced.wait_for_child("device.create", &request);
        let plug = traced.wait_for_child("device.plug", &request);
        traced.wait_for_child("device.connect", &plug);
    }
    let request = traced.wait_for_span("DELETE /v1/vms/{vm}/disks/{id}", |_| true);
    traced.wait_for_child("device.request_removal", &request);
    // The removal itself is an action of the guest, which has no spans.
    let spans = traced.spans();
    let of_devices = spans.iter().filter(|span| {
        let name = span["name"].as_str().unwrap();
        name.starts_with("device.")
    });
    assert_eq!(of_devices.count(), 3 * 3 + 1, "{spans:?}");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn forked_vms_export_their_spans() {
    let traced = TracedUser::new();
    let user = &traced.user;
    let how = ["run", "--detach", "--set=lifecycle.forkable=true"];
    traced.run(user.script_command(&how, "web", COUNT, &[]));
    user.wait_for_output("web", "COUNT 3\r\n");
    traced.kiln(&["fork", "--name=child", "web"]);
    // The first VM ends, so only the child uses the exporter.
    user.kiln(&["rm", "--force", "web"]);
    traced.kiln(&["pause", "child"]);

    let fork = traced.wait_for_span("vm.fork", |span| span["traceId"] == TRACE);
    let child = traced.wait_for_child("vm.create_child", &fork);
    assert!(is_of_vm(&child, "child"), "{child}");
    let pause = "POST /v1/vms/{vm}/pause";
    traced.wait_for_span(pause, |span| is_of_vm(span, "child"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_missing_collector_does_not_delay_a_vm() {
    let user = User::new();
    let with_endpoint = |mut command: Command| {
        // No program listens on this port.
        command.env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9");
        command.env("OTEL_EXPORTER_OTLP_TIMEOUT", "2000");
        let outcome = Outcome::of(command);
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
    };
    with_endpoint(user.script_command(&["run", "--detach"], "web", COUNT, &[]));
    user.wait_for_output("web", "COUNT 3\r\n");
    let started = Instant::now();
    for _ in 0..50 {
        with_endpoint(user.command(&["pause", "web"]));
        with_endpoint(user.command(&["resume", "web"]));
    }
    // With one timeout per command, this would take 200 s.
    assert!(started.elapsed() < Duration::from_secs(60));
    let count = || user.kiln(&["logs", "web"]).matches("COUNT").count();
    let before = count();
    wait_until("the guest continues", || count() > before + 2);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_log_in_json_contains_the_name_of_the_vm() {
    let user = User::new();
    let how = ["--log-format=json", "run"];
    let mut command = user.script_command(&how, "web", COUNT, &[]);
    command.stdout(Stdio::null()).stderr(Stdio::piped());
    let kiln = command.spawn().unwrap();
    wait_until("the VM", || {
        user.list() == [("web".into(), "running".into())]
    });
    user.kiln(&["rm", "--force", "web"]);
    let output = output_of(kiln).unwrap();
    let line: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(line["message"], "the VM was killed", "{line}");
    assert_eq!(line["vm"], "web", "{line}");
}
