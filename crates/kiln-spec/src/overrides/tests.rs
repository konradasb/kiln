//! Tests of overrides.

use std::num::NonZeroU64;

use kiln_error_codes::ErrorCode;
use kiln_units::ByteSize;
use serde_json::json;

use super::*;
use crate::{DeadlineAction, NetworkBackend, SerialSpec};

/// Returns the spec of a saved VM.
fn saved() -> VmSpec {
    let mut spec = VmSpec::from_value(json!({
        "name": "web",
        "boot": { "kernel": "/vmlinux", "arguments": "quiet" },
        "disks": [
            { "path": "/a.img", "read_only": true },
            { "id": "data", "path": "/b.img", "overlay": "/b.overlay", "layers": ["/a.overlay"] },
        ],
        "networks": [{ "tap": "tap0", "mac": "06:00:00:00:00:01" }, { "backend": "automatic" }],
        "shares": [{ "path": "/srv", "read_only": true }],
        "balloon": { "deflate_on_oom": false },
        "vsock": { "cid": 7, "socket": "/web.vsock", "host_ports": { "80": "/80.sock" } },
        "serial": { "output": "file", "path": "/web.log", "keep": "1MiB" },
    }))
    .unwrap();
    spec.name_devices();
    spec
}

/// Returns the spec of a VM after a restore with these overrides.
fn restored(overrides: Value) -> Result<VmSpec, SpecError> {
    let mut spec = saved();
    SpecOverrides::from_value(overrides)?.apply_to(&mut spec)?;
    spec.validate()?;
    Ok(spec)
}

#[test]
fn the_use_of_the_page_cache_can_change() {
    let spec = restored(json!({ "disks": { "data": { "direct_io": true } } })).unwrap();
    assert!(spec.disks[1].direct_io && !spec.disks[0].direct_io);
    let back = json!({ "disks": { "data": { "direct_io": false } } });
    let mut spec = spec;
    SpecOverrides::from_value(back)
        .unwrap()
        .apply_to(&mut spec)
        .unwrap();
    assert_eq!(spec, saved());
}

#[test]
fn all_host_resources_can_be_replaced() {
    let everything = json!({
        "name": "other",
        "boot": { "kernel": "/new/vmlinux", "initramfs": "/new/initramfs" },
        "memory": { "track_changes": true },
        "balloon": { "size": "8MiB" },
        "io": { "workers": 3 },
        "disks": {
            "disk0": {
                "path": "/new/a.img",
                "rate_limit": { "operations": 7 },
                "rate_limit_group": "all",
            },
            "data": {
                "path": "/new/b.img",
                "overlay": "/new/b.overlay",
                "layers": ["/new/a.overlay"],
            },
        },
        "networks": {
            "net0": { "backend": "automatic" },
            "net1": {
                "tap": "tap7",
                "receive_rate_limit": { "bandwidth": "1MiB" },
                "send_rate_limit": { "bandwidth": "2MiB" },
                "rate_limit_group": "all",
            },
        },
        "shares": { "share0": { "path": "/new/srv" } },
        "vsock": { "cid": 9, "socket": "/new/vsock", "host_ports": {} },
        "serial": {
            "output": "fifo",
            "path": "/new/fifo",
            "rate_limit": { "bandwidth": "1KiB" },
        },
        "lifecycle": {
            "on_stop": "exit",
            "on_reboot": "restart",
            "on_panic": "stop",
            "panic_dump": "/new/core",
            "forkable": true,
            "shutdown_timeout_ms": 60000,
        },
        "rate_limits": { "all": { "bandwidth": "3MiB", "bandwidth_burst": "4MiB" } },
    });
    let overrides = SpecOverrides::from_value(everything.clone()).unwrap();
    assert_eq!(serde_json::to_value(&overrides).unwrap(), everything);
    overrides.require_absolute_paths().unwrap();
    let expected = VmSpec::from_value(json!({
        "name": "other",
        "boot": {
            "kernel": "/new/vmlinux",
            "initramfs": "/new/initramfs",
            "arguments": "quiet",
        },
        "memory": { "track_changes": true },
        "balloon": { "size": "8MiB", "deflate_on_oom": false },
        "io": { "workers": 3 },
        "disks": [
            {
                "id": "disk0",
                "path": "/new/a.img",
                "read_only": true,
                "rate_limit": { "operations": 7 },
                "rate_limit_group": "all",
            },
            {
                "id": "data",
                "path": "/new/b.img",
                "overlay": "/new/b.overlay",
                "layers": ["/new/a.overlay"],
            },
        ],
        "networks": [
            { "id": "net0", "backend": "automatic", "mac": "06:00:00:00:00:01" },
            {
                "id": "net1",
                "tap": "tap7",
                "receive_rate_limit": { "bandwidth": "1MiB" },
                "send_rate_limit": { "bandwidth": "2MiB" },
                "rate_limit_group": "all",
            },
        ],
        "shares": [{ "tag": "share0", "path": "/new/srv", "read_only": true }],
        "vsock": { "cid": 9, "socket": "/new/vsock" },
        "serial": {
            "output": "fifo",
            "path": "/new/fifo",
            "rate_limit": { "bandwidth": "1KiB" },
        },
        "lifecycle": {
            "on_stop": "exit",
            "on_reboot": "restart",
            "on_panic": "stop",
            "panic_dump": "/new/core",
            "forkable": true,
            "shutdown_timeout_ms": 60000,
        },
        "rate_limits": { "all": { "bandwidth": "3MiB", "bandwidth_burst": "4MiB" } },
    }));
    assert_eq!(restored(everything).unwrap(), expected.unwrap());
}

#[test]
fn a_panic_snapshot_and_a_crash_dump_replace_each_other() {
    let files = |spec: &VmSpec| {
        let lifecycle = &spec.lifecycle;
        [&lifecycle.panic_dump, &lifecycle.panic_snapshot].map(Option::is_some)
    };
    let mut spec = saved();
    for (field, expected) in [
        ("panic_dump", [true, false]),
        ("panic_snapshot", [false, true]),
        ("on_panic", [false, true]),
        ("panic_dump", [true, false]),
    ] {
        let value = if field == "on_panic" { "stop" } else { "/new" };
        let overrides = json!({ "lifecycle": { field: value } });
        let overrides = SpecOverrides::from_value(overrides).unwrap();
        overrides.apply_to(&mut spec).unwrap();
        assert_eq!(files(&spec), expected, "{field}");
    }
}

#[test]
fn a_vhost_user_device_can_have_another_socket() {
    let mut spec = saved();
    let devices = json!([{ "id": "fast", "type": "entropy", "socket": "/old.sock" }]);
    spec.vhost_user = serde_json::from_value(devices).unwrap();
    let everything = json!({ "vhost_user": { "fast": { "socket": "/new.sock" } } });
    let overrides = SpecOverrides::from_value(everything.clone()).unwrap();
    assert_eq!(serde_json::to_value(&overrides).unwrap(), everything);
    overrides.apply_to(&mut spec).unwrap();
    assert_eq!(spec.vhost_user[0].socket, PathBuf::from("/new.sock"));
    spec.validate().unwrap();
}

#[test]
fn settings_without_an_override_remain() {
    assert_eq!(restored(json!({})).unwrap(), saved());
    assert_eq!(
        serde_json::to_value(SpecOverrides::default()).unwrap(),
        json!({})
    );
    let kept = restored(json!({ "serial": { "keep": "2MiB" }, "vsock": {} })).unwrap();
    let serial = SerialSpec {
        keep: Some(ByteSize::from_mib(2)),
        ..saved().serial
    };
    assert_eq!((kept.serial, kept.vsock), (serial, saved().vsock));
    // The path and the size do not apply to a terminal.
    let terminal = restored(json!({ "serial": { "output": "terminal" } })).unwrap();
    assert_eq!(terminal.serial, SerialSpec::default());
}

#[test]
fn a_deadline_remains_unless_it_is_replaced_or_removed() {
    let mut spec = saved();
    let after = NonZeroU64::new(5000).unwrap();
    let deadline = Some(DeadlineSpec::new(after, DeadlineAction::Stop));
    spec.lifecycle.deadline = deadline;
    let other = Some(DeadlineSpec::new(after, DeadlineAction::Pause));
    for (overrides, expected) in [
        (json!({}), deadline),
        (json!({ "deadline": other }), other),
        (json!({ "deadline": {} }), None),
    ] {
        let overrides = SpecOverrides::from_value(json!({ "lifecycle": overrides })).unwrap();
        let mut restored = spec.clone();
        overrides.apply_to(&mut restored).unwrap();
        assert_eq!(restored.lifecycle.deadline, expected);
    }
}

#[test]
fn a_temporary_overlay_can_replace_an_overlay() {
    let temporary = json!({ "disks": { "data": { "temporary_overlay": "/tmp" } } });
    let disk = restored(temporary).unwrap().disks.remove(1);
    let of_disk = (disk.overlay, disk.temporary_overlay, disk.layers);
    let layers = vec![PathBuf::from("/a.overlay")];
    assert_eq!(of_disk, (None, Some("/tmp".into()), layers));
}

#[test]
fn layers_follow_their_disk_server() {
    let mut spec = saved();
    spec.disks[1].set_layer_server(LayerServerSpec::new("/old.sock"));
    spec.disks[1].layers.push("/old.sock/first".into());
    let overridden = |overrides: Value| {
        let mut spec = spec.clone();
        let overrides = json!({ "disks": { "data": overrides } });
        let overrides = SpecOverrides::from_value(overrides).unwrap();
        overrides.apply_to(&mut spec).unwrap();
        spec.validate().unwrap();
        let disk = spec.disks.remove(1);
        (disk.layer_server.unwrap().socket, disk.layers)
    };
    let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
    let server = json!({ "socket": "/new.sock", "on_timeout": "stop" });
    let moved = overridden(json!({ "layer_server": server }));
    let expected = paths(&["/a.overlay", "/new.sock/first"]);
    assert_eq!(moved, ("/new.sock".into(), expected));
    let layers = ["/new.sock/second"];
    let replaced = overridden(json!({ "layer_server": server, "layers": layers }));
    assert_eq!(replaced, ("/new.sock".into(), paths(&layers)));

    // The first disk has no overlay.
    let error = restored(json!({ "disks": { "disk0": { "layer_server": server } } })).unwrap_err();
    assert_eq!(error.pointer(), "/disks/disk0/layer_server");
}

#[test]
fn changes_visible_to_the_guest_are_refused() {
    let unknown = ErrorCode::UnknownField;
    let invalid = ErrorCode::InvalidValue;
    for (overrides, code, pointer) in [
        (
            json!({ "memory": { "size": "1GiB" } }),
            unknown,
            "/memory/size",
        ),
        (json!({ "cpu": { "count": 2 } }), unknown, "/cpu"),
        (
            json!({ "boot": { "arguments": "" } }),
            unknown,
            "/boot/arguments",
        ),
        (json!({ "vsock": { "cid": 2 } }), invalid, "/vsock/cid"),
        (
            json!({ "disks": { "data": { "read_only": true } } }),
            unknown,
            "/disks/data/read_only",
        ),
        (
            json!({ "networks": { "net0": { "mac": "06:00:00:00:00:02" } } }),
            unknown,
            "/networks/net0/mac",
        ),
        (
            json!({ "disks": { "disk1": { "path": "/x" } } }),
            invalid,
            "/disks/disk1",
        ),
        (
            json!({ "disks": { "disk0": { "overlay": "/x" } } }),
            invalid,
            "/disks/disk0/overlay",
        ),
        (
            json!({ "disks": { "disk0": { "temporary_overlay": "/x" } } }),
            invalid,
            "/disks/disk0/temporary_overlay",
        ),
        (
            json!({ "disks": { "data": { "overlay": "/x", "temporary_overlay": "/x" } } }),
            invalid,
            "/disks/1/temporary_overlay",
        ),
        (
            json!({ "disks": { "disk0": { "layers": ["/x"] } } }),
            invalid,
            "/disks/disk0/layers",
        ),
        (
            json!({ "networks": { "disk0": { "tap": "x" } } }),
            invalid,
            "/networks/disk0",
        ),
        (json!({ "name": "../x" }), invalid, "/name"),
        (
            json!({ "networks": { "net0": { "backend": "automatic", "tap": "x" } } }),
            invalid,
            "/networks/0/tap",
        ),
    ] {
        let error = restored(overrides.clone()).unwrap_err();
        assert_eq!(error.code(), code, "{overrides}: {error}");
        assert_eq!(error.pointer(), pointer, "{error}");
    }
    let error = restored(json!({ "disks": { "root": {} } })).unwrap_err();
    assert!(error.to_string().contains("`disk0`, `data`"), "{error}");
}

#[test]
fn relative_paths_are_detected_in_all_fields() {
    for (overrides, pointer) in [
        (json!({ "boot": { "kernel": "x" } }), "/boot/kernel"),
        (json!({ "boot": { "initramfs": "x" } }), "/boot/initramfs"),
        (
            json!({ "disks": { "a": { "path": "x" } } }),
            "/disks/a/path",
        ),
        (
            json!({ "disks": { "a": { "temporary_overlay": "x" } } }),
            "/disks/a/temporary_overlay",
        ),
        (
            json!({ "disks": { "a": { "path": "/x", "overlay": "x" } } }),
            "/disks/a/overlay",
        ),
        (
            json!({ "disks": { "a": { "layers": ["/x", "x"] } } }),
            "/disks/a/layers/1",
        ),
        (
            json!({ "disks": { "a": { "layer_server": { "socket": "x" } } } }),
            "/disks/a/layer_server/socket",
        ),
        (json!({ "vsock": { "socket": "x" } }), "/vsock/socket"),
        (
            json!({ "vsock": { "host_ports": { "80": "x" } } }),
            "/vsock/host_ports/80",
        ),
        (json!({ "serial": { "path": "x" } }), "/serial/path"),
        (
            json!({ "lifecycle": { "panic_dump": "x" } }),
            "/lifecycle/panic_dump",
        ),
        (
            json!({ "lifecycle": { "panic_snapshot": "x" } }),
            "/lifecycle/panic_snapshot",
        ),
    ] {
        let mut overrides = SpecOverrides::from_value(overrides).unwrap();
        let error = overrides.require_absolute_paths().unwrap_err();
        assert_eq!(error.pointer(), pointer);
        overrides.resolve_paths(Path::new("/vms"));
        overrides.require_absolute_paths().unwrap();
    }
}

#[test]
fn published_ports_can_change_and_are_removed_with_the_backend() {
    let user = json!({ "networks": {
        "net0": { "backend": "user", "ports": ["8081:80", "udp:5353:53"] },
    } });
    let mut spec = restored(user).unwrap();
    assert_eq!(spec.networks[0].ports.len(), 2);
    let mut change = |card: Value| {
        let overrides = json!({ "networks": { "net0": card } });
        let overrides = SpecOverrides::from_value(overrides).unwrap();
        overrides.apply_to(&mut spec).unwrap();
        let ports = spec.networks[0].ports.iter();
        ports.map(ToString::to_string).collect::<Vec<_>>()
    };
    assert_eq!(change(json!({})), ["8081:80", "udp:5353:53"]);
    assert_eq!(change(json!({ "ports": ["82:80"] })), ["82:80"]);
    // Only a userspace network supports published ports.
    assert_eq!(change(json!({ "tap": "tap0" })), [""; 0]);
}

#[test]
fn a_socket_replaces_the_ports_and_is_removed_with_the_backend() {
    let mut spec = saved();
    let mut change = |card: Value| {
        let overrides = json!({ "networks": { "net0": card } });
        let overrides = SpecOverrides::from_value(overrides).unwrap();
        overrides.apply_to(&mut spec).unwrap();
        let card = &spec.networks[0];
        (card.backend, card.socket.clone(), card.ports.len())
    };
    let socket = Some(PathBuf::from("/passt.sock"));
    let user = NetworkBackend::User;
    let ports = json!({ "backend": "user", "ports": ["8081:80"] });
    assert_eq!(change(ports.clone()), (user, None, 1));
    let connected = (user, socket, 0);
    assert_eq!(change(json!({ "socket": "/passt.sock" })), connected);
    assert_eq!(change(json!({ "reach": ["dns"] })), connected);
    assert_eq!(change(ports), (user, None, 1));
    change(json!({ "socket": "/passt.sock" }));
    assert_eq!(
        change(json!({ "tap": "tap0" })),
        (NetworkBackend::Tap, None, 0)
    );
}

#[test]
fn a_saved_descriptor_must_be_replaced() {
    let mut saved = saved();
    saved.disks[0].path = "/dev/fd/5".into();
    saved.networks[0].tap = Some("/dev/fd/6".to_owned());
    assert_eq!(saved.descriptors().into_iter().collect::<Vec<_>>(), [5, 6]);
    let restored = |overrides: Value| {
        let mut spec = saved.clone();
        let overrides = SpecOverrides::from_value(overrides).unwrap();
        overrides.apply_to(&mut spec).map(|()| spec)
    };
    let tap = json!({ "net0": { "tap": "tap1" } });
    for (overrides, place) in [
        (json!({}), "/disks/0/path"),
        // The number now refers to the file of another disk, which the first disk must not use.
        (
            json!({ "networks": tap, "disks": { "data": { "path": "/dev/fd/5" } } }),
            "/disks/0/path",
        ),
        (
            json!({ "disks": { "disk0": { "path": "/dev/fd/6" } } }),
            "/networks/0/tap",
        ),
    ] {
        let error = restored(overrides).unwrap_err();
        assert_eq!(error.pointer(), place, "{error}");
    }
    let replaced = json!({ "networks": tap, "disks": { "disk0": { "path": "/dev/fd/9" } } });
    let spec = restored(replaced).unwrap();
    assert_eq!(spec.descriptors().into_iter().collect::<Vec<_>>(), [9]);
}

#[test]
fn a_layer_in_a_saved_passed_directory_must_be_replaced() {
    let mut saved = saved();
    saved.disks[0].overlay = Some("/overlay".into());
    saved.disks[0].layers = vec!["/base".into(), "/dev/fd/5/disk-disk0".into()];
    let restored = |overrides: Value| {
        let mut spec = saved.clone();
        let overrides = SpecOverrides::from_value(overrides).unwrap();
        overrides.apply_to(&mut spec).map(|()| spec)
    };
    let error = restored(json!({})).unwrap_err();
    assert_eq!(error.pointer(), "/disks/0/layers/1", "{error}");
    assert!(error.to_string().contains("disk `disk0`"), "{error}");
    let layers = ["/base", "/snapshot/disk-disk0"];
    let spec = restored(json!({ "disks": { "disk0": { "layers": layers } } })).unwrap();
    assert_eq!(spec.disks[0].layers, layers.map(PathBuf::from));
}
