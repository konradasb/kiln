//! Tests of the export of traces.

use std::fs;
use std::process::Command;

use kiln_lab_files::{run_program, wait_until};
use serde_json::Value;

use super::shares::processes;
use super::{Host, is_confined};

/// The trace of the caller.
const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

impl Host {
    /// Runs a command as a part of a trace, whose spans are exported to a file.
    fn trace(&self, mut command: Command) {
        let file = self.directory.join("spans");
        command.env(
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            format!("file://{}", file.display()),
        );
        command.env("TRACEPARENT", format!("00-{TRACE}-00f067aa0ba902b7-01"));
        let output = run_program(&mut command).unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
    }

    /// Returns all spans that have been exported.
    fn spans(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.directory.join("spans")).unwrap_or_default();
        // The last line can be incomplete.
        let lines = text
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'));
        let spans = lines.flat_map(|line| {
            let mut document: Value = serde_json::from_str(line).unwrap();
            let spans = document["resourceSpans"][0]["scopeSpans"][0]["spans"].take();
            spans.as_array().unwrap().clone()
        });
        spans.collect()
    }

    /// Waits for the span of an operation on a VM.
    fn wait_for_span(&self, name: &str, vm: &str) -> Value {
        let mut found = None;
        wait_until(name, || {
            let mut spans = self.spans().into_iter();
            found = spans.find(|span| {
                let attributes = span["attributes"].as_array().into_iter().flatten();
                let mut names = attributes.filter(|attribute| attribute["key"] == "kiln.vm.name");
                span["name"] == name && names.any(|name| name["value"]["stringValue"] == vm)
            });
            found.is_some()
        });
        let span = found.unwrap();
        assert_eq!(span["traceId"], TRACE, "{span}");
        span
    }
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_vm_and_its_children_export_their_spans() {
    let host = Host::new();
    host.trace(host.run(&["--detach", "--name=web", "--set=lifecycle.forkable=true"]));
    // The helper for forks and the exporter.
    let helpers = host.helpers_of("web");
    assert_eq!(helpers.len(), 2);
    for helper in helpers {
        let process = helper.parse().unwrap();
        wait_until("the process is confined", || is_confined(process));
    }
    host.trace(host.kiln(&["fork", "--name=one", "web"]));
    let child = host.wait_for_span("vm.create_child", "one");
    let is_parent = |span: &Value| span["spanId"] == child["parentSpanId"];
    wait_until("the span of the fork", || {
        let mut spans = host.spans().into_iter();
        spans.any(|span| is_parent(&span) && span["name"] == "vm.fork")
    });
    // The child uses the exporter of its parent, also after the end of the parent.
    host.output_of(&["rm", "--force", "web"]);
    host.trace(host.kiln(&["pause", "one"]));
    host.wait_for_span("POST /v1/vms/{vm}/pause", "one");
    host.output_of(&["rm", "--force", "one"]);
    wait_until("all processes exit", || processes(&host).is_empty());
}
