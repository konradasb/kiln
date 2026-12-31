//! Tests of the routes with a simulated service.

use std::collections::BTreeSet;
use std::os::unix::net::UnixStream;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::*;
use crate::http::Persistence;
use crate::{
    AddDisk, CreateForks, CreateVm, Feature, RecordWorkingSet, SimulatedService, SnapshotFormats,
};

/// Sends a request, and returns the status, the headers and the body.
fn send(
    service: &mut SimulatedService,
    method: &str,
    target: &str,
    body: &str,
) -> (u16, String, Value) {
    send_with(service, method, target, body, Vec::new())
}

/// Sends a request with open files.
fn send_with(
    service: &mut SimulatedService,
    method: &str,
    target: &str,
    body: &str,
    files: Vec<OwnedFd>,
) -> (u16, String, Value) {
    let request = Request {
        method: method.to_owned(),
        target: target.to_owned(),
        body: body.as_bytes().to_vec(),
        persistence: Persistence::KeepAlive,
        upgrades: Vec::new(),
        last_event_id: None,
        trace_parent: None,
    };
    let version = Version::new("1.2.3", &[Feature::Pause], SnapshotFormats::default());
    let (stream, _client) = UnixStream::pair().unwrap();
    let line = Line {
        stream: &stream,
        received: &[],
        files,
    };
    let Outcome::Answered(response) = answer(service, &version, &request, line) else {
        panic!("the service took over the connection");
    };
    let bytes = String::from_utf8(response.to_bytes(Persistence::KeepAlive)).unwrap();
    let (head, body) = bytes.split_once("\r\n\r\n").unwrap();
    let document = serde_json::from_str(body).unwrap_or_default();
    (response.status(), head.to_owned(), document)
}

const WEB: &str = r#"{ "spec": { "name": "web", "boot": { "kernel": "/vmlinux" } } }"#;

#[test]
fn requests_change_the_vm_state() {
    let service = &mut SimulatedService::default();
    assert_eq!(send(service, "GET", "/v1/vms", "").2, json!({ "vms": [] }));
    let (status, head, vm) = send(service, "POST", "/v1/vms", WEB);
    assert_eq!((status, &vm["state"]), (201, &json!("created")));
    assert!(head.contains("Location: /v1/vms/web\r\n"), "{head}");
    assert_eq!(send(service, "POST", "/v1/vms", WEB).0, 200);
    for (path, body, state) in [
        ("start", "", "running"),
        ("pause", "{}", "paused"),
        ("resume", "", "running"),
        ("stop", "", "stopped"),
    ] {
        let path = format!("/v1/vms/web/{path}");
        let (status, _, vm) = send(service, "POST", &path, body);
        assert_eq!((status, &vm["state"]), (200, &json!(state)));
        assert_eq!(send(service, "GET", "/v1/vms/web", "").2, vm);
    }
    assert_eq!(send(service, "DELETE", "/v1/vms/web", "").0, 204);
    let (status, head, problem) = send(service, "GET", "/v1/vms/web", "");
    assert_eq!((status, &problem["code"]), (404, &json!("KILN-E0302")));
    assert!(head.contains("application/problem+json"), "{head}");
}

#[test]
fn a_running_vm_can_be_resized() {
    let service = &mut SimulatedService::default();
    send(service, "POST", "/v1/vms", WEB);
    let (status, _, problem) = send(service, "GET", "/v1/vms/web/balloon", "");
    assert_eq!((status, &problem["code"]), (409, &json!("KILN-E0310")));
    send(service, "DELETE", "/v1/vms/web", "");
    let spec = r#"{ "spec": { "name": "web", "boot": { "kernel": "/k" }, "balloon": {} } }"#;
    send(service, "POST", "/v1/vms", spec);
    // A request without changes succeeds.
    for (update, size) in [
        (r#"{ "balloon": { "size": "64MiB" } }"#, "64MiB"),
        (r#"{ "balloon": {} }"#, "64MiB"),
        ("{}", "64MiB"),
        (r#"{ "balloon": { "size": "0B" } }"#, "0B"),
    ] {
        let (status, _, vm) = send(service, "PATCH", "/v1/vms/web", update);
        assert_eq!(
            (status, &vm["spec"]["balloon"]["size"]),
            (200, &json!(size))
        );
        let (status, _, balloon) = send(service, "GET", "/v1/vms/web/balloon", "");
        assert_eq!((status, &balloon["size"]), (200, &json!(size)));
    }
    let update = r#"{ "disks": { "disk0": { "size": "2GiB" }, "disk1": {} } }"#;
    let (status, _, vm) = send(service, "PATCH", "/v1/vms/web", update);
    assert_eq!(
        (status, &vm["disks"]),
        (200, &json!({ "disk0": { "size": "2GiB" } }))
    );
    let deadline = r#"{ "lifecycle": { "deadline": { "after_ms": 9, "action": "stop" } } }"#;
    let (_, _, vm) = send(service, "PATCH", "/v1/vms/web", deadline);
    assert_eq!(vm["deadline"], json!({ "time_left_ms": 9 }));
    let removed = r#"{ "lifecycle": { "deadline": {} } }"#;
    let (_, _, vm) = send(service, "PATCH", "/v1/vms/web", removed);
    assert_eq!(vm["deadline"], json!(null));
    let (status, _, problem) = send(service, "PATCH", "/v1/vms/web", r#"{ "ballon": {} }"#);
    assert_eq!((status, &problem["fix"]), (422, &json!("use `balloon`")));
}

/// Returns this number of open files.
fn files(count: usize) -> Vec<OwnedFd> {
    let open = || std::fs::File::open("/dev/null").unwrap().into();
    std::iter::repeat_with(open).take(count).collect()
}

#[test]
fn devices_can_be_added_and_removed() {
    let service = &mut SimulatedService::default();
    send(service, "POST", "/v1/vms", WEB);
    let disk = "/v1/vms/web/disks/data";
    let plain = r#"{ "disk": { "path": "/a" }, "image": { "fd": 0 } }"#;
    for (body, count, status) in [(plain, 1, 201), (plain, 1, 200), (plain, 0, 422)] {
        assert_eq!(
            send_with(service, "PUT", disk, body, files(count)).0,
            status
        );
    }
    let other = plain.replace("/a", "/b");
    let (status, _, problem) = send_with(service, "PUT", disk, &other, files(1));
    assert_eq!((status, &problem["code"]), (409, &json!("KILN-E0314")));

    let card = r#"{ "network": { "tap": "tap0" }, "device": { "fd": 0 }, "mtu": 1500 }"#;
    let (status, _, vm) = send_with(service, "PUT", "/v1/vms/web/networks/lan", card, files(1));
    assert_eq!(status, 201);
    assert_eq!(vm["spec"]["networks"][0]["id"], "lan");
    assert_eq!(vm["spec"]["disks"][0]["id"], "data");

    let share = r#"{ "share": { "path": "/src" }, "directory": { "fd": 0 } }"#;
    let target = "/v1/vms/web/shares/src";
    for status in [201, 200] {
        let (answer, _, vm) = send_with(service, "PUT", target, share, files(1));
        assert_eq!(
            (answer, &vm["spec"]["shares"][0]["tag"]),
            (status, &json!("src"))
        );
    }
    assert_eq!(send(service, "DELETE", target, "").0, 202);
    assert_eq!(send(service, "DELETE", target, "").0, 404);

    let back_end = r#"{ "vhost_user": { "type": "block", "socket": "/disk.sock" },
                       "connection": { "fd": 0 }, "directory": { "fd": 1 } }"#;
    let target = "/v1/vms/web/vhost-user/fast";
    for status in [201, 200] {
        let (answer, _, vm) = send_with(service, "PUT", target, back_end, files(2));
        assert_eq!(
            (answer, &vm["spec"]["vhost_user"][0]["id"]),
            (status, &json!("fast"))
        );
    }
    assert_eq!(send(service, "DELETE", target, "").0, 202);
    assert_eq!(send(service, "DELETE", target, "").0, 404);

    let pmem = r#"{ "pmem": { "path": "/tools.ext4" }, "image": { "fd": 0 } }"#;
    let target = "/v1/vms/web/pmem/tools";
    for status in [201, 200] {
        let (answer, _, vm) = send_with(service, "PUT", target, pmem, files(1));
        assert_eq!(
            (answer, &vm["spec"]["pmem"][0]["id"]),
            (status, &json!("tools"))
        );
    }
    assert_eq!(send(service, "DELETE", target, "").0, 202);
    assert_eq!(send(service, "DELETE", target, "").0, 404);

    // The response contains the device, because the guest may take its time.
    let (status, _, vm) = send(service, "DELETE", disk, "");
    assert_eq!(
        (status, &vm["spec"]["disks"][0]["id"]),
        (202, &json!("data"))
    );
    let (status, _, problem) = send(service, "DELETE", disk, "");
    assert_eq!((status, &problem["code"]), (404, &json!("KILN-E0313")));
    assert_eq!(
        send(service, "DELETE", "/v1/vms/web/networks/lan", "").0,
        202
    );
}

#[test]
fn an_invalid_device_has_a_pointer() {
    let service = &mut SimulatedService::default();
    send(service, "POST", "/v1/vms", WEB);
    for (body, count, pointer) in [
        (
            r#"{ "disk": { "path": "a" }, "image": { "fd": 0 } }"#,
            1,
            "/disk/path",
        ),
        (
            r#"{ "disk": { "id": "other", "path": "/a" }, "image": { "fd": 0 } }"#,
            1,
            "/disk/id",
        ),
        (
            r#"{ "disk": { "path": "/a" }, "image": { "fd": 1 } }"#,
            1,
            "/image/fd",
        ),
        (
            r#"{ "disk": { "path": "/a", "overlay": "/b" }, "image": { "fd": 0 } }"#,
            1,
            "/overlay",
        ),
        (
            r#"{ "disk": { "path": "/a", "overlay": "/b" }, "image": { "fd": 0 },
                 "overlay": { "writable": { "fd": 1 }, "readable": { "fd": 1 } } }"#,
            2,
            "/overlay/readable/fd",
        ),
        (
            r#"{ "disk": { "path": "/a", "read_only": true, "server": { "image": "web" } },
                 "image": { "fd": 0 } }"#,
            1,
            "/server_directory",
        ),
        (
            r#"{ "disk": { "path": "/a", "read_only": true, "server": { "image": "web" } },
                 "image": { "fd": 0 }, "server_directory": { "fd": 1 } }"#,
            1,
            "/server_directory/fd",
        ),
    ] {
        let target = "/v1/vms/web/disks/data";
        let (status, _, problem) = send_with(service, "PUT", target, body, files(count));
        assert_eq!(
            (status, &problem["pointer"]),
            (422, &json!(pointer)),
            "{problem}"
        );
    }
    let network = r#"{ "network": { "tap": "t", "vhost": true }, "device": { "fd": 0 }, "mtu": 1500,
                       "other_queues": [{ "fd": 1 }, { "fd": 2 }], "vhost": [{ "fd": 3 }] }"#;
    let target = "/v1/vms/web/networks/lan";
    for (count, pointer) in [(2, "/other_queues/1/fd"), (3, "/vhost/0/fd")] {
        let (_, _, problem) = send_with(service, "PUT", target, network, files(count));
        assert_eq!(problem["pointer"], pointer);
    }
    for (share, count, pointer) in [
        (r#"{ "path": "src" }"#, 1, "/share/path"),
        (r#"{ "path": "/src", "tag": "b" }"#, 1, "/share/tag"),
        (r#"{ "path": "/src" }"#, 0, "/directory/fd"),
    ] {
        let body = format!(r#"{{ "share": {share}, "directory": {{ "fd": 0 }} }}"#);
        let target = "/v1/vms/web/shares/a";
        let (_, _, problem) = send_with(service, "PUT", target, &body, files(count));
        assert_eq!(problem["pointer"], pointer);
    }
    for (socket, count, pointer) in [
        ("disk.sock", 2, "/vhost_user/socket"),
        ("/disk.sock", 0, "/connection/fd"),
        ("/disk.sock", 1, "/directory/fd"),
    ] {
        let body = format!(
            r#"{{ "vhost_user": {{ "type": "block", "socket": "{socket}" }},
                  "connection": {{ "fd": 0 }}, "directory": {{ "fd": 1 }} }}"#
        );
        let target = "/v1/vms/web/vhost-user/a";
        let (_, _, problem) = send_with(service, "PUT", target, &body, files(count));
        assert_eq!(problem["pointer"], pointer);
    }
    for (pmem, count, pointer) in [
        (r#"{ "path": "tools" }"#, 1, "/pmem/path"),
        (r#"{ "path": "/tools", "id": "b" }"#, 1, "/pmem/id"),
        (r#"{ "path": "/tools" }"#, 0, "/image/fd"),
    ] {
        let body = format!(r#"{{ "pmem": {pmem}, "image": {{ "fd": 0 }} }}"#);
        let target = "/v1/vms/web/pmem/a";
        let (_, _, problem) = send_with(service, "PUT", target, &body, files(count));
        assert_eq!(problem["pointer"], pointer);
    }
}

#[test]
fn metrics_are_text() {
    let service = &mut SimulatedService::default();
    let (status, head, _) = send(service, "GET", "/v1/metrics", "");
    assert_eq!(status, 200);
    let content_type = "\r\nContent-Type: text/plain; version=0.0.4;";
    assert!(head.contains(content_type), "{head}");
}

#[test]
fn invalid_requests_have_a_code_and_a_pointer() {
    let service = &mut SimulatedService::default();
    let relative = r#"{ "spec": { "disks": [{ "path": "a" }] } }"#;
    let unknown = r#"{ "spec": { "cpu": { "cuont": 1 } } }"#;
    for (method, target, body, status, code, pointer) in [
        ("GET", "/", "", 404, "KILN-E0702", None),
        ("GET", "/v1/vms/", "", 404, "KILN-E0702", None),
        ("GET", "/v1/vms/a/b/start", "", 404, "KILN-E0702", None),
        ("PUT", "/v1/vms", "", 405, "KILN-E0703", None),
        ("GET", "/v1/vms/a/disks/b", "", 405, "KILN-E0703", None),
        ("PUT", "/v1/vms/a/disks/", "", 404, "KILN-E0702", None),
        ("PUT", "/v1/vms/a/disks/b/c", "", 404, "KILN-E0702", None),
        ("DELETE", "/v1/vms/a/disks/b", "", 404, "KILN-E0302", None),
        ("get", "/v1/vms", "", 405, "KILN-E0703", None),
        ("GET", "/v1/vms?a=b", "", 400, "KILN-E0701", None),
        ("GET", "/v1/vms/a/console", "", 426, "KILN-E0705", None),
        ("POST", "/v1/vms", "", 422, "KILN-E0204", None),
        ("POST", "/v1/vms", "{}", 422, "KILN-E0205", None),
        (
            "POST",
            "/v1/vms",
            relative,
            422,
            "KILN-E0205",
            Some("/spec/disks/0/path"),
        ),
        (
            "POST",
            "/v1/vms",
            unknown,
            422,
            "KILN-E0201",
            Some("/spec/cpu/cuont"),
        ),
        ("POST", "/v1/vms/a/start", "", 404, "KILN-E0302", None),
        (
            "POST",
            "/v1/vms/a/stop",
            "{\"now\":1}",
            422,
            "KILN-E0201",
            Some("/now"),
        ),
    ] {
        let (actual, _, problem) = send(service, method, target, body);
        assert_eq!(actual, status, "{method} {target}: {problem}");
        assert_eq!(problem["status"], status);
        assert_eq!(problem["code"], code, "{problem}");
        let actual = problem.get("pointer").and_then(Value::as_str);
        assert_eq!(actual, pointer, "{problem}");
    }
    let (_, head, _) = send(service, "PUT", "/v1/vms", "");
    assert!(head.contains("Allow: GET, POST\r\n"), "{head}");
}

#[test]
fn routes_are_unique() {
    for (position, route) in ROUTES.iter().enumerate() {
        for other in &ROUTES[position + 1..] {
            assert_ne!(route.id, other.id);
            assert_ne!((route.method, route.path), (other.method, other.path));
        }
    }
}

#[test]
fn the_version_and_the_openapi_document_are_served() {
    let service = &mut SimulatedService::default();
    let (status, _, version) = send(service, "GET", "/v1/version", "");
    let expected = json!({
        "version": "1.2.3",
        "api": "1.4",
        "features": ["pause"],
        "snapshot_format": { "writes": 0, "reads": [] },
        "memory_protocol": [1, 2],
    });
    assert_eq!((status, &version), (200, &expected));
    let version: Version = serde_json::from_value(version).unwrap();
    assert!(version.has(Feature::Pause));
    assert!(!version.has(Feature::Disk));
}

#[test]
fn only_a_process_since_version_1_4_of_the_api_accepts_files_of_vhost_net() {
    let mut version = Version::new("1.2.3", &[], SnapshotFormats::default());
    assert!(version.accepts_vhost_files());
    for (api, accepts) in [("1.3", false), ("1.4", true), ("1.10", true), ("", false)] {
        api.clone_into(&mut version.api);
        assert_eq!(version.accepts_vhost_files(), accepts, "{api}");
    }
}

#[test]
fn a_vm_has_exactly_one_source() {
    let service = &mut SimulatedService::default();
    let both = r#"{ "spec": { "boot": { "kernel": "/k" } }, "snapshot": { "path": "/s" } }"#;
    for (body, detail) in [
        ("{}", "exactly one of `spec` and `snapshot`"),
        (both, "exactly one of `spec` and `snapshot`"),
        (r#"{ "snapshot": { "path": "s" } }"#, "absolute"),
        (
            r#"{ "snapshot": { "path": "/s", "parents": ["/a", "b"] } }"#,
            "absolute",
        ),
        (r#"{ "snapshot": { "path": "/s", "x": 1 } }"#, "x"),
        (
            r#"{ "snapshot": { "path": "/s", "overrides": { "cpu": {} } } }"#,
            "snapshot.overrides.cpu",
        ),
        (
            r#"{ "snapshot": { "path": "/s", "overrides": { "serial": { "path": "x" } } } }"#,
            "absolute",
        ),
        (
            r#"{ "snapshot": { "path": "/s", "memory": { "source": "server" } } }"#,
            "socket",
        ),
        (
            r#"{ "snapshot": { "path": "/s", "clock": "stop" } }"#,
            "clock",
        ),
        (
            r#"{ "snapshot": { "path": "/s", "memory": { "source": "server", "socket": "m" } } }"#,
            "absolute",
        ),
        (
            r#"{ "snapshot": { "path": "/s", "disk_server": { "socket": "d" } } }"#,
            "absolute",
        ),
        (
            r#"{ "snapshot": { "path": "/s", "disk_server": { "socket": "/dev/fd/5" } } }"#,
            "a connection for each layer",
        ),
        (
            r#"{ "snapshot": { "path": "/s", "files": { "/t/state": "/dev/fd/5" } } }"#,
            "not the path of a file",
        ),
    ] {
        let (status, _, problem) = send(service, "POST", "/v1/vms", body);
        assert_eq!(status, 422, "{problem}");
        let said = problem["detail"].as_str().unwrap();
        assert!(said.contains(detail), "{body}: {said}");
    }
    // The second request finds an existing VM.
    for (body, status) in [
        (r#"{ "snapshot": { "path": "/s" } }"#, 201),
        (
            r#"{ "snapshot": { "path": "/s", "clock": "continue" } }"#,
            200,
        ),
    ] {
        assert_eq!(send(service, "POST", "/v1/vms", body).0, status);
    }
}

#[test]
fn the_files_of_a_snapshot_arrive_with_the_request() {
    let service = &mut SimulatedService::default();
    let body = json!({ "snapshot": {
        "path": "/s",
        "parents": ["/dev/fd/9"],
        "files": { "/s/state": "/dev/fd/7", "/s/memory": "/dev/fd/3" },
    } });
    let body = body.to_string();
    let (status, _, problem) = send_with(service, "POST", "/v1/vms", &body, files(2));
    assert_eq!((status, &problem["code"]), (422, &json!("KILN-E0416")));
    let (status, _, vm) = send_with(service, "POST", "/v1/vms", &body, files(3));
    assert_eq!(status, 201, "{vm}");
}

#[test]
fn every_request_is_documented_and_no_other() {
    let page = include_str!("../../../../docs/api.md");
    let (_, section) = page.split_once("\n## Requests\n").unwrap();
    let (section, _) = section.split_once("\n## ").unwrap();
    let rows = section.lines().filter_map(|line| line.strip_prefix("| `"));
    let documented: BTreeSet<_> = rows
        .map(|row| row.split_once('`').unwrap().0.to_owned())
        .collect();
    let routes = ROUTES.iter();
    let routes = routes.map(|route| format!("{} {}", route.method, route.path));
    assert_eq!(documented, routes.collect());
}

/// Returns the error of a JSON example that is not a valid `T`.
fn error_as<T: DeserializeOwned>(sample: Value) -> Option<serde_json::Error> {
    serde_json::from_value::<T>(sample).err()
}

#[test]
fn the_documents_in_the_guides_are_valid() {
    let pages = [
        include_str!("../../../../docs/api.md"),
        include_str!("../../../../docs/forks.md"),
        include_str!("../../../../docs/hotplug.md"),
        include_str!("../../../../docs/INTERFACE.md"),
        include_str!("../../../../docs/memory-server-protocol.md"),
        include_str!("../../../../docs/operations.md"),
        include_str!("../../../../docs/snapshots.md"),
    ];
    for page in pages {
        for block in page.split("```json\n").skip(1) {
            let (text, _) = block.split_once("```").unwrap();
            let sample: Value = serde_json::from_str(text).unwrap();
            let has = |name| sample.get(name).is_some();
            let error = if has("file") {
                error_as::<RecordWorkingSet>(sample)
            } else if has("spec") || has("snapshot") {
                error_as::<CreateVm>(sample)
            } else if has("children") {
                error_as::<CreateForks>(sample)
            } else if has("state") || has("stream") {
                error_as::<CreateSnapshot>(sample)
            } else if has("disk") {
                error_as::<AddDisk>(sample)
            } else if has("api") {
                error_as::<Version>(sample)
            } else if has("code") {
                error_as::<Problem>(sample)
            } else {
                // The messages of memory servers have a test in their crate.
                let is_message = sample.as_object().is_some_and(|fields| fields.len() == 1);
                assert!(is_message, "unknown document: {text}");
                None
            };
            assert!(error.is_none(), "{error:?}: {text}");
        }
    }
}

/// The server postpones such a request while the guest waits for its memory.
#[test]
fn snapshots_and_dumps_as_a_stream_pause_the_guest() {
    for (operation, body, is_pausing) in [
        (Operation::Save, json!({ "stream": {} }), true),
        (Operation::Save, json!({ "stream": { "fd": 0 } }), true),
        (
            Operation::Save,
            json!({ "state": { "fd": 0 }, "memory": { "fd": 1 } }),
            false,
        ),
        (Operation::Dump, json!({ "stream": {} }), true),
        (Operation::Dump, json!({ "stream": { "fd": 0 } }), true),
        (Operation::Dump, json!({ "file": { "fd": 0 } }), false),
    ] {
        let bytes = body.to_string().into_bytes();
        assert_eq!(operation.pauses_guest(&bytes), is_pausing, "{body}");
    }
}
