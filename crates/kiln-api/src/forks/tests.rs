//! Tests of fork requests.

use std::fs::File;

use serde_json::{Value, json};

use super::*;

/// Returns a request with all fields, whose files have consecutive positions from 0.
fn complete_request() -> Value {
    json!({
        "children": [{
            "name": "web-1",
            "listener": { "fd": 0 },
            "stdin": { "fd": 1 },
            "stdout": { "fd": 2 },
            "keep": "1MiB",
            "stderr": { "fd": 3 },
            "networks": {
                "net0": {
                    "device": { "fd": 4 },
                    "mtu": 1500,
                    "rules": { "fd": 5 },
                    "address": "198.18.0.5",
                },
                "net1": {
                    "device": { "fd": 6 },
                    "other_queues": [{ "fd": 7 }],
                    "mtu": 9000,
                    "tap": "tap7",
                    "vhost": [{ "fd": 8 }, { "fd": 9 }],
                },
            },
            "vsock": { "listener": { "fd": 10 }, "socket": "/web-1.vsock", "cid": 5 },
            "disks": {
                "a/~": {
                    "temporary_overlay": "/tmp",
                    "writable": { "fd": 11 },
                    "readable": { "fd": 12 },
                },
            },
        }],
        "disks": {
            "disk0": {
                "overlay": "/web.overlay",
                "writable": { "fd": 13 },
                "readable": { "fd": 14 },
            },
        },
        "start": true,
    })
}

#[test]
fn every_file_is_converted_once_with_its_pointer() {
    let request: CreateForks = serde_json::from_value(complete_request()).unwrap();
    let mut places = Vec::new();
    let same = request.try_map_files(|file, pointer| {
        places.push((file.fd, pointer.to_owned()));
        Ok::<_, ()>(file)
    });
    assert_eq!(
        serde_json::to_value(same.unwrap()).unwrap(),
        complete_request()
    );
    assert_eq!(places.len(), 15);
    for (fd, place) in places {
        // The document contains this position at the pointer.
        assert_eq!(
            complete_request().pointer(&place),
            Some(&json!(fd)),
            "{place}"
        );
    }
}

#[test]
fn every_path_has_its_pointer() {
    let request: CreateForks = serde_json::from_value(complete_request()).unwrap();
    let paths = request.paths();
    assert_eq!(paths.len(), 3);
    for (place, path) in paths {
        assert_eq!(
            complete_request().pointer(&place),
            Some(&json!(path)),
            "{place}"
        );
    }
}

#[test]
fn a_missing_file_is_reported_with_its_pointer() {
    let files = |count| {
        let file = File::open("/dev/null").unwrap();
        let files = (0..count).map(|_| file.try_clone().unwrap().into());
        let request: CreateForks = serde_json::from_value(complete_request()).unwrap();
        request.files(files.collect())
    };
    files(15).unwrap();
    let problem = files(12).unwrap_err();
    let pointer = problem.pointer.as_deref();
    assert_eq!(pointer, Some("/children/0/disks/a~1~0/readable/fd"));
}

#[test]
fn a_child_needs_only_a_name_and_a_socket() {
    let child = json!({ "children": [{ "name": "a", "listener": { "fd": 0 } }] });
    let request: CreateForks = serde_json::from_value(child).unwrap();
    assert!(!request.start && request.children[0].stdin.is_none());
    let without = json!({ "children": [{ "name": "a" }] });
    serde_json::from_value::<CreateForks>(without).unwrap_err();
}
