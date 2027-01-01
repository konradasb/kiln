//! Valid requests to the API server. A fuzzer almost never finds a path, a body and files that
//! belong together.

/// A request to the VM `a` or its device `b`.
#[derive(Clone, Copy, Debug)]
pub(super) struct ValidRequest {
    /// The method.
    pub(super) method: &'static str,
    /// The path.
    pub(super) path: &'static str,
    /// The body, which refers to the passed files by their indices.
    pub(super) body: &'static str,
    /// The number of passed files.
    pub(super) file_count: usize,
}

/// Creates a description of a request.
const fn request(
    method: &'static str,
    path: &'static str,
    body: &'static str,
    file_count: usize,
) -> ValidRequest {
    ValidRequest {
        method,
        path,
        body,
        file_count,
    }
}

/// Requests with a body, for each operation that accepts one.
pub(super) const VALID_REQUESTS: [ValidRequest; 17] = [
    request("PATCH", "/v1/vms/a", r#"{"metadata": {"b": [1]}}"#, 0),
    request(
        "PUT",
        "/v1/vms/a/disks/b",
        r#"{"disk": {"id": "b", "path": "/b"}, "image": {"fd": 0}}"#,
        1,
    ),
    request(
        "POST",
        "/v1/vms/a/disks/b/unlisted-layers",
        r#"{"file": {"fd": 0}}"#,
        1,
    ),
    request(
        "PUT",
        "/v1/vms/a/disks/b/merged-layer",
        r#"{"count": 2, "path": "/b", "layer": {"fd": 0}}"#,
        1,
    ),
    request(
        "PUT",
        "/v1/vms/a/networks/b",
        r#"{"network": {"id": "b", "tap": "b"}, "device": {"fd": 0}, "mtu": 1500}"#,
        1,
    ),
    request(
        "PUT",
        "/v1/vms/a/shares/b",
        r#"{"share": {"path": "/b"}, "directory": {"fd": 0}}"#,
        1,
    ),
    request(
        "PUT",
        "/v1/vms/a/vhost-user/b",
        r#"{"vhost_user": {"id": "b", "type": "file-system", "socket": "/b"}, "connection": {"fd": 0}, "directory": {"fd": 1}}"#,
        2,
    ),
    request(
        "PUT",
        "/v1/vms/a/pmem/b",
        r#"{"pmem": {"id": "b", "path": "/b"}, "image": {"fd": 0}}"#,
        1,
    ),
    request(
        "PUT",
        "/v1/vms/a/host-devices/b",
        r#"{"host_device": {"id": "b", "address": "0000:01:00.0"}, "device": {"fd": 0}, "memory": {"fd": 1}}"#,
        2,
    ),
    request(
        "POST",
        "/v1/vms/a/snapshots",
        r#"{"state": {"fd": 0}, "memory": {"fd": 1}}"#,
        2,
    ),
    request("POST", "/v1/vms/a/snapshots", r#"{"stream": {"fd": 0}}"#, 1),
    request("POST", "/v1/vms/a/dumps", r#"{"file": {"fd": 0}}"#, 1),
    request(
        "POST",
        "/v1/vms/a/migrations",
        r#"{"connection": {"fd": 0}, "max_pause_ms": 9}"#,
        1,
    ),
    request(
        "POST",
        "/v1/vms/a/working-set",
        r#"{"snapshot": "/b", "file": {"fd": 0}}"#,
        1,
    ),
    request(
        "POST",
        "/v1/vms/a/forks",
        r#"{"children": [{"name": "b", "listener": {"fd": 0}}]}"#,
        1,
    ),
    request(
        "POST",
        "/v1/vms",
        r#"{"spec": {"name": "a", "boot": {"kernel": "/b"}}}"#,
        0,
    ),
    request("POST", "/v1/vms", r#"{"snapshot": {"path": "/b"}}"#, 0),
];
