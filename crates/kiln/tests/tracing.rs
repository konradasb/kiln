//! Integration tests of the export of traces and of the log in JSON. They need no guest.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use kiln_lab_files::{LimitedReader, RunningProgram, kiln_program, run_program, wait_until};
use kiln_test_files::TestDirectory;
use serde_json::Value;

/// The time limit for a response or an export.
const DEADLINE: Duration = Duration::from_secs(60);

/// The trace of the caller.
const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

/// The span of the caller.
const PARENT: &str = "00f067aa0ba902b7";

/// Returns the path of `kiln`. On Linux, another host than the one that builds it runs the tests.
fn program() -> PathBuf {
    if cfg!(target_os = "macos") {
        env!("CARGO_BIN_EXE_kiln").into()
    } else {
        kiln_program()
    }
}

/// A request that a collector has received.
#[derive(Debug)]
struct Export {
    /// The first line and the headers.
    head: String,
    /// The document.
    body: Value,
}

/// Reads one request, and accepts it.
fn receive(mut stream: impl Read + Write, exports: &Sender<Export>) {
    let mut reader = BufReader::new(&mut stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut head).unwrap(), 0, "{head}");
    }
    let length = head.to_ascii_lowercase();
    let (_, length) = length.split_once("content-length: ").unwrap();
    let length = length.lines().next().unwrap().parse().unwrap();
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
        .unwrap();
    let body = serde_json::from_slice(&body).unwrap();
    // The test may have ended.
    let _ = exports.send(Export { head, body });
}

/// Starts a collector on a TCP port, and returns its URL.
fn tcp_collector() -> (String, Receiver<Export>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    // The exporter resolves the name.
    let url = format!("http://localhost:{}", listener.local_addr().unwrap().port());
    let (sender, receiver) = channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            receive(stream.unwrap(), &sender);
        }
    });
    (url, receiver)
}

/// A `kiln serve` process in a directory of its own. It ends before the directory is removed.
struct Served {
    kiln: RunningProgram,
    directory: TestDirectory,
}

impl Served {
    /// Starts the process with these options and environment variables.
    fn start(directory: TestDirectory, options: &[&str], variables: &[(&str, &str)]) -> Self {
        let mut command = Command::new(program());
        command.args(options).arg("serve").arg("--socket");
        command.arg(directory.join("api"));
        command.envs(variables.iter().copied());
        command.stdin(Stdio::null()).stderr(Stdio::piped());
        let served = Self {
            kiln: RunningProgram::start(&mut command).unwrap(),
            directory,
        };
        wait_until("the socket exists", || {
            served.directory.join("api").exists()
        });
        served
    }

    /// Sends a request with the trace context of the caller, and returns the first line of the
    /// response.
    fn send(&self, method: &str, path: &str) -> String {
        let mut stream = UnixStream::connect(self.directory.join("api")).unwrap();
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: kiln\r\nConnection: close\r\n\
             traceparent: 00-{TRACE}-{PARENT}-01\r\nContent-Length: 2\r\n\r\n{{}}"
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response.lines().next().unwrap().to_owned()
    }

    /// Kills the process, and returns its standard error, which the exporter closes at its end.
    /// Warnings about a host that cannot create VMs are left out, because no test needs one. On
    /// macOS, the program is not signed for this.
    fn end(mut self) -> String {
        self.kiln.kill().unwrap();
        let mut said = String::new();
        let mut error = LimitedReader::new(self.kiln.stderr.take().unwrap());
        error.read_to_string(&mut said).unwrap();
        let lines = said.split_inclusive('\n');
        let is_about_vms = |line: &&str| {
            line.contains("/dev/kvm") || line.contains("com.apple.security.hypervisor")
        };
        lines.filter(|line| !is_about_vms(line)).collect()
    }
}

/// Checks the span of a refused request to pause a VM that does not exist.
fn check_refused_pause(document: &Value) {
    let resource = &document["resourceSpans"][0];
    let service = &resource["resource"]["attributes"][0];
    assert_eq!(service["key"], "service.name", "{document}");
    assert_eq!(service["value"]["stringValue"], "kiln", "{document}");
    let spans = resource["scopeSpans"][0]["spans"].as_array().unwrap();
    assert_eq!(spans.len(), 1, "{document}");
    let span = &spans[0];
    assert_eq!(span["traceId"], TRACE);
    assert_eq!(span["parentSpanId"], PARENT);
    assert_eq!(span["name"], "POST /v1/vms/{vm}/pause");
    assert_eq!(span["status"]["code"], 2);
}

#[test]
#[cfg_attr(target_os = "linux", ignore = "needs a lab host")]
fn a_request_is_exported_over_tcp() {
    let (url, exports) = tcp_collector();
    let variables = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &*url),
        ("OTEL_EXPORTER_OTLP_HEADERS", "x-tenant=blue"),
    ];
    let served = Served::start(TestDirectory::new("tracing"), &[], &variables);
    let status = served.send("POST", "/v1/vms/web/pause");
    assert_eq!(status, "HTTP/1.1 404 Not Found");
    let export = exports.recv_timeout(DEADLINE).unwrap();
    let head = &export.head;
    assert!(head.starts_with("POST /v1/traces HTTP/1.1\r\n"), "{head}");
    assert!(head.contains("x-tenant: blue\r\n"), "{head}");
    check_refused_pause(&export.body);
    assert_eq!(served.end(), "");
}

/// A guest that takes over the process cannot read a variable that the process does not have.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a lab host"]
fn the_process_and_its_exporter_forget_the_variables_of_the_caller() {
    let (url, exports) = tcp_collector();
    let directory = TestDirectory::new("tracing");
    let runtime = directory.display().to_string();
    let variables = [
        ("AWS_SECRET_ACCESS_KEY", "token"),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &*url),
        ("OTEL_EXPORTER_OTLP_HEADERS", "authorization=token"),
        ("XDG_RUNTIME_DIR", &*runtime),
    ];
    let served = Served::start(directory, &[], &variables);
    served.send("POST", "/v1/vms/web/pause");
    let export = exports.recv_timeout(DEADLINE).unwrap();
    assert!(export.head.contains("authorization: token\r\n"));
    let marked = format!("XDG_RUNTIME_DIR={runtime}");
    let mut names = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap() {
        let process = entry.unwrap().path();
        // Other entries have no such file, and processes can end.
        let listed = std::fs::read(process.join("environ")).unwrap_or_default();
        let listed: Vec<_> = listed.split(|byte| *byte == 0).collect();
        // The process of this test sets the variables only for its children.
        if listed.contains(&marked.as_bytes()) {
            names.push(std::fs::read_to_string(process.join("comm")).unwrap());
            let has_secret = |text: &&[u8]| text.ends_with(b"token") || text.starts_with(b"OTEL_");
            assert!(!listed.iter().any(has_secret), "{names:?}");
        }
    }
    for name in ["kiln\n", "kiln-trace\n"] {
        assert!(names.iter().any(|other| other == name), "{names:?}");
    }
    assert_eq!(served.end(), "");
}

#[test]
#[cfg_attr(target_os = "linux", ignore = "needs a lab host")]
fn the_last_spans_are_exported_over_a_socket_after_the_end_of_kiln() {
    let directory = TestDirectory::new("tracing");
    let path = directory.join("collector");
    let listener = UnixListener::bind(&path).unwrap();
    let endpoint = format!("unix://{}", path.display());
    let variables = [("OTEL_EXPORTER_OTLP_ENDPOINT", &*endpoint)];
    let served = Served::start(directory, &[], &variables);
    served.send("POST", "/v1/vms/web/pause");
    let (sender, exports) = channel();
    thread::spawn(move || receive(listener.accept().unwrap().0, &sender));
    // The batch is not complete at this time.
    assert_eq!(served.end(), "");
    check_refused_pause(&exports.recv_timeout(DEADLINE).unwrap().body);
}

#[test]
#[cfg_attr(target_os = "linux", ignore = "needs a lab host")]
fn a_missing_collector_only_causes_a_warning_in_the_log() {
    let directory = TestDirectory::new("tracing");
    let endpoint = format!("unix://{}", directory.join("missing").display());
    let variables = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &*endpoint),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "300"),
    ];
    let served = Served::start(directory, &["--log-format=json"], &variables);
    for _ in 0..1000 {
        let status = served.send("POST", "/v1/vms/web/pause");
        assert_eq!(status, "HTTP/1.1 404 Not Found");
    }
    let said = served.end();
    let lines = said.lines().map(|line| serde_json::from_str(line).unwrap());
    let lines: Vec<Value> = lines.collect();
    assert!(lines.iter().all(|line| line["level"] == "warn"), "{said}");
    let is_failed_export = |line: &Value| {
        let message = line["message"].as_str().unwrap();
        message.starts_with("cannot export ") && message.contains(&endpoint)
    };
    assert!(lines.iter().any(is_failed_export), "{said}");
    // The number of messages does not depend on the number of lost spans.
    assert!(lines.len() < 30, "{said}");
}

#[test]
#[cfg_attr(target_os = "linux", ignore = "needs a lab host")]
fn an_invalid_endpoint_does_not_prevent_the_start() {
    let variables = [("OTEL_EXPORTER_OTLP_ENDPOINT", "https://collector")];
    let served = Served::start(TestDirectory::new("tracing"), &[], &variables);
    served.send("POST", "/v1/vms/web/pause");
    let said = served.end();
    assert!(
        said.starts_with("warn: traces are not exported: "),
        "{said}"
    );
}

#[test]
#[cfg_attr(target_os = "linux", ignore = "needs a lab host")]
fn invalid_headers_do_not_prevent_the_start() {
    let (url, _exports) = tcp_collector();
    let variables = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &*url),
        ("OTEL_EXPORTER_OTLP_HEADERS", "secret"),
    ];
    let served = Served::start(TestDirectory::new("tracing"), &[], &variables);
    served.send("POST", "/v1/vms/web/pause");
    let said = served.end();
    let expected = "error: the trace exporter has failed: OTEL_EXPORTER_OTLP_HEADERS: ";
    assert!(
        said.contains(expected) && !said.contains("secret"),
        "{said}"
    );
}

#[test]
#[cfg_attr(target_os = "linux", ignore = "needs a lab host")]
fn a_failure_of_a_command_is_one_line_in_json() {
    let directory = TestDirectory::new("tracing");
    let mut command = Command::new(program());
    command.args(["pause", "web"]).stdin(Stdio::null());
    command.env("KILN_LOG_FORMAT", "json");
    command.env("XDG_RUNTIME_DIR", &*directory);
    command.env("TRACEPARENT", format!("00-{TRACE}-{PARENT}-01"));
    let output = run_program(&mut command).unwrap();
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let line: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(line["level"], "error", "{line}");
    assert_eq!(line["code"], "KILN-E0302", "{line}");
}
