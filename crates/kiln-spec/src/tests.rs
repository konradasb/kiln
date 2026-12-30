//! Tests of the parsing and the validation of specs.

mod documentation;
mod networks;

use std::path::{Path, PathBuf};
use std::slice;

use kiln_error_codes::ErrorCode;
use kiln_units::ByteSize;
use proptest::prelude::*;
use schemars::generate::SchemaSettings;
use serde_json::{Value, json};

use super::*;

/// A spec with a value other than the default for each field.
pub(crate) const EVERYTHING: &str = r#"
    name = "web"
    [boot]
    kernel = "vmlinux"
    initramfs = "/boot/initramfs.cpio"
    arguments = "console=ttyS0"
    extra_arguments = "quiet"
    [cpu]
    count = 2
    max = 8
    performance_counters = true
    profile = { without = ["avx512f"], vendor = "intel", address_bits = 39 }
    [memory]
    size = "1GiB"
    max = "4GiB"
    track_changes = true
    huge_pages = "off"
    prefault = true
    shared = true
    [balloon]
    size = "128MiB"
    free_page_reporting = false
    deflate_on_oom = false
    [io]
    workers = 2
    [[disks]]
    id = "root"
    path = "rootfs.ext4"
    size = "20GiB"
    overlay = "web.overlay"
    layers = ["warm.overlay"]
    layer_server = { socket = "layers.sock", timeout_ms = 5000 }
    read_only = false
    queues = 4
    format = "raw"
    rate_limit = { bandwidth = "100MiB", operations = 5000 }
    rate_limit_group = "storage"
    [[disks]]
    path = "scratch.ext4"
    temporary_overlay = "scratch"
    server = { image = "scratch", timeout_ms = 5000, on_timeout = "stop" }
    [[disks]]
    path = "data.qcow2"
    format = "qcow2"
    referenced_files = ["base.img"]
    read_only = true
    direct_io = true
    [[networks]]
    backend = "automatic"
    queues = 2
    reach = ["internet"]
    [[networks]]
    backend = "user"
    ports = ["8080:80", "udp:0.0.0.0:5353:53"]
    [[networks]]
    backend = "user"
    socket = "passt.sock"
    [[networks]]
    id = "lan"
    tap = "tap0"
    mac = "06:00:00:00:00:01"
    vhost = false
    receive_rate_limit = { bandwidth = "10MiB", bandwidth_burst = "1MiB" }
    send_rate_limit = { operations = 1000, operations_burst = 10 }
    rate_limit_group = "storage"
    [[shares]]
    tag = "source"
    path = "src"
    read_only = true
    [vsock]
    cid = 4
    socket = "vsock.sock"
    host_ports = { 5000 = "agent.sock" }
    [serial]
    output = "file"
    path = "console.log"
    keep = "1MiB"
    rate_limit = { bandwidth = "1MiB" }
    [lifecycle]
    on_stop = "exit"
    on_reboot = "restart"
    on_panic = "stop"
    panic_dump = "web.core"
    hotplug = true
    shutdown_timeout_ms = 60000
    deadline = { after_ms = 30000, action = "pause" }
    [rate_limits.storage]
    bandwidth = "1GiB"
    [[pmem]]
    id = "tools"
    path = "tools.ext4"
    read_only = true
    [pmem.rate_limit]
    operations = 10
    operations_burst = 1
    [metadata]
    hostname = "web"
    latest.meta-data.tags = ["a", 1, 1.5, true]
"#;

/// Returns the validated spec of a VM with these additional fields.
pub(crate) fn vm(fields: &Value) -> Result<VmSpec, SpecError> {
    let mut document = json!({ "boot": { "kernel": "/vmlinux" } });
    let fields = fields.as_object().unwrap().clone();
    document.as_object_mut().unwrap().extend(fields);
    let mut spec = VmSpec::from_value(document)?;
    spec.name_devices();
    spec.validate()?;
    Ok(spec)
}

/// Returns the validated spec of a disk with these fields.
pub(crate) fn disk(fields: &str) -> Result<DiskSpec, SpecError> {
    let toml = format!("boot.kernel = 'vmlinux'\ndisks = [{{ {fields} }}]");
    let mut spec = VmSpec::from_toml(&toml)?;
    spec.name_devices();
    spec.validate()?;
    Ok(spec.disks.remove(0))
}

/// The remaining fields, which cannot be combined with some of the others.
pub(crate) const REMAINING: &str = r#"
    [[vhost_user]]
    id = "fast"
    type = "network"
    socket = "network.sock"
    queues = 2
    queue_size = 512
    mac = "06:00:00:00:00:02"
    [[host_devices]]
    id = "storage"
    address = "0000:01:00.0"
"#;

/// Parses and validates a spec.
fn check(toml: &str) -> Result<VmSpec, SpecError> {
    let mut spec = VmSpec::from_toml(toml)?;
    spec.name_devices();
    spec.validate()?;
    Ok(spec)
}

#[test]
fn only_the_kernel_is_required() {
    let spec = check("boot.kernel = 'vmlinux'").unwrap();
    assert_eq!((spec.cpu.count, spec.io.workers), (1, 1));
    assert_eq!(spec.memory.size, ByteSize::from_mib(512));
    assert_eq!(spec.serial.output, SerialOutput::Terminal);
    let defaults = if cfg!(target_arch = "x86_64") {
        "console=ttyS0 reboot=k panic=1 pci=noearly"
    } else {
        "console=ttyS0 reboot=k panic=1"
    };
    assert_eq!(spec.kernel_arguments(), defaults);
    let spec = check("boot.kernel = 'vmlinux'\nmemory.max = '1GiB'").unwrap();
    let arguments = spec.kernel_arguments();
    assert!(arguments.ends_with(" memory_hotplug.online_policy=auto-movable"));
}

#[test]
fn toml_and_json_are_equivalent() {
    check(EVERYTHING).unwrap();
    let mut spec = VmSpec::from_toml(&[EVERYTHING, REMAINING].concat()).unwrap();
    // This field and `panic_dump` are mutually exclusive.
    spec.lifecycle.panic_snapshot = Some("web.panic".into());
    spec.name_devices();
    let json = serde_json::to_string(&spec).unwrap();
    assert_eq!(VmSpec::from_json(&json).unwrap(), spec);
    // The spec contains each field of the schema.
    let json: Value = serde_json::from_str(&json).unwrap();
    let schema = VmSpec::json_schema();
    for (name, part) in schema["properties"].as_object().unwrap() {
        assert!(!json[name].is_null(), "{name} is missing");
        let Some(definition) = definition(&schema, part) else {
            continue;
        };
        // Some fields are mutually exclusive, so the lists have several entries.
        let actual = json[name]
            .as_array()
            .map_or(slice::from_ref(&json[name]), Vec::as_slice);
        for field in definition["properties"].as_object().unwrap().keys() {
            let is_there = actual.iter().any(|item| !item[field].is_null());
            assert!(is_there, "{name}.{field} is missing");
        }
    }
}

/// Returns the schema definition for a field that contains an object or a list of objects.
fn definition<'a>(schema: &'a Value, part: &Value) -> Option<&'a Value> {
    let choices = part["anyOf"].as_array().and_then(|choices| choices.first());
    let references = [Some(part), part.get("items"), choices];
    let reference = references
        .into_iter()
        .flatten()
        .find_map(|part| part["$ref"].as_str())?;
    schema.pointer(reference.strip_prefix('#')?)
}

#[test]
fn invalid_metadata_is_refused() {
    let check = |metadata: &str| {
        check(&format!(
            "boot.kernel = 'vmlinux'\nnetworks = [{{ tap = 'tap0' }}]\n[metadata]\n{metadata}"
        ))
    };
    assert_eq!(check("").unwrap().metadata, Some(Metadata::new()));
    // The braces, the name, the punctuation and the quotation marks have 9 bytes.
    check(&format!("a = '{}'", "x".repeat(65_536 - 9))).unwrap();
    let error = check(&format!("a = '{}'", "x".repeat(65_536 - 8))).unwrap_err();
    assert_eq!(error.pointer(), "/metadata");
    let error = check("a = [{ b = 2026-12-23 }]").unwrap_err();
    assert_eq!(error.pointer(), "/metadata/a");
    let error = self::check("boot.kernel = 'vmlinux'\nmetadata = {}").unwrap_err();
    assert!(error.to_string().contains("--net"), "{error}");
}

#[test]
fn an_error_contains_the_location_the_cause_and_the_fix() {
    let kernel = "boot.kernel = 'vmlinux'\n";
    for (toml, code, pointer, message, fix) in [
        (
            "disks = [{ path = 'a', readonly = true }]",
            ErrorCode::UnknownField,
            "/disks/0/readonly",
            "unknown field `disks[0].readonly`",
            Some("use `read_only`"),
        ),
        (
            "cpu.colour = 1",
            ErrorCode::UnknownField,
            "/cpu/colour",
            "unknown field `cpu.colour`",
            Some(
                "valid fields are `count`, `max`, `performance_counters`, `nested_virtualization`, `hyper_v`, `profile`",
            ),
        ),
        (
            "disks = [{ path = 'a' }, {}]",
            ErrorCode::MissingField,
            "/disks/1/path",
            "`disks[1].path` is missing",
            None,
        ),
        (
            "memory.size = 512",
            ErrorCode::InvalidValue,
            "/memory/size",
            "`memory.size`: `512` has no unit; write `512MiB`, for example",
            None,
        ),
        (
            "cpu.count = '2'",
            ErrorCode::InvalidValue,
            "/cpu/count",
            "`cpu.count`: expected an integer from 0 to 4294967295, found the string \"2\"",
            None,
        ),
        (
            "disks = [{ path = 'a', format = 'vdi' }]",
            ErrorCode::InvalidValue,
            "/disks/0/format",
            "`disks[0].format`: `vdi` is not one of `raw`, `qcow2`, `vhd`, `vhdx`, `vmdk`",
            None,
        ),
        (
            "serial.output = 1",
            ErrorCode::InvalidValue,
            "/serial/output",
            "`serial.output`: expected a string, found a number",
            None,
        ),
        (
            "vsock.host_ports.http = 'a'",
            ErrorCode::InvalidValue,
            "/vsock/host_ports/http",
            "`vsock.host_ports.http`: expected an integer from 0 to 4294967295, found the string \"http\"",
            None,
        ),
    ] {
        let error = check(&format!("{kernel}{toml}")).unwrap_err();
        let actual = (
            error.code(),
            error.pointer(),
            error.to_string(),
            error.fix(),
        );
        let expected = (
            code,
            pointer.to_owned(),
            message.to_owned(),
            fix.map(str::to_owned),
        );
        assert_eq!(actual, expected);
    }
}

#[test]
fn errors_do_not_contain_rust_terms() {
    for toml in [
        "name = 1",
        "boot = 1",
        "boot.kernel = 1",
        "cpu = 'a'",
        "cpu.count = 1.5",
        "cpu.count = -1",
        "cpu.count = 5000000000",
        "lifecycle.shutdown_timeout_ms = 0",
        "lifecycle.shutdown_timeout_ms = 'a'",
        "lifecycle.deadline.after_ms = 0",
        "cpu.performance_counters = 'yes'",
        "memory.size = true",
        "disks = 'a'",
        "disks = [1]",
        "networks = [{ tap = 'a', mac = 1 }]",
        "vsock.host_ports = 'a'",
        "serial.output = []",
    ] {
        let message = VmSpec::from_toml(toml).unwrap_err().to_string();
        for word in [
            "u32",
            "struct",
            "Spec",
            "path string",
            "sequence",
            "map",
            "boolean",
        ] {
            assert!(!message.contains(word), "{message}");
        }
    }
}

#[test]
fn a_client_accepts_responses_of_a_newer_version() {
    let text = json!({
        "boot": { "kernel": "/vmlinux", "splash": "/logo" },
        "vsock": { "cid": 3, "host_ports": { "5000": "/agent" }, "kind": "new" },
        "disks": [{ "path": "/a", "cache": { "size": 1 } }],
        "tpm": {},
    });
    let text = text.to_string();
    let spec: VmSpec = read_json(text.as_bytes(), UnknownFields::Ignore).unwrap();
    assert_eq!(spec.boot.kernel, Some("/vmlinux".into()));
    assert_eq!(spec.disks[0].path, Path::new("/a"));
    assert_eq!(spec.vsock.unwrap().host_ports[&5000], Path::new("/agent"));
    // Known fields are still validated.
    let wrong = br#"{ "cpu": { "count": "two", "new": 1 } }"#;
    let error = read_json::<VmSpec>(wrong, UnknownFields::Ignore).unwrap_err();
    assert_eq!(error.pointer(), "/cpu/count");
    assert!(VmSpec::from_json(&text).is_err());
}

#[test]
fn a_syntax_error_contains_the_line_number() {
    let error = VmSpec::from_toml("name = 'web'\ncpu = {").unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidSpecSyntax);
    assert!(error.to_string().contains("line 2"), "{error}");
    let error = VmSpec::from_json("{\n\"name\": }").unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidSpecSyntax);
    assert!(error.to_string().contains("line 2"), "{error}");
}

#[test]
fn firmware_replaces_the_kernel() {
    let firmware = "boot.firmware = 'CLOUDHV.fd'";
    let mut spec = check(firmware).unwrap();
    spec.resolve_paths(Path::new("/vms/web"));
    assert_eq!(spec.boot.firmware, Some("/vms/web/CLOUDHV.fd".into()));
    for field in ["kernel", "initramfs", "arguments", "extra_arguments"] {
        let error = check(&format!("{firmware}\nboot.{field} = 'a'")).unwrap_err();
        assert_eq!(error.pointer(), format!("/boot/{field}"));
        assert!(error.to_string().contains("boot.firmware"), "{error}");
    }
}

#[test]
fn invalid_combinations_are_refused() {
    assert_eq!(
        check("").unwrap_err().to_string(),
        "`boot.kernel` is missing"
    );
    for (toml, pointer) in [
        ("name = '../web'", "/name"),
        ("name = ''", "/name"),
        ("cpu.count = 0", "/cpu/count"),
        ("cpu.count = 256", "/cpu/count"),
        ("memory.size = '0B'", "/memory/size"),
        ("memory.size = '5000B'", "/memory/size"),
        ("memory.max = '256MiB'", "/memory/max"),
        ("memory.max = '513MiB'", "/memory/max"),
        ("balloon.size = '512MiB'", "/balloon/size"),
        ("balloon.size = '5000B'", "/balloon/size"),
        ("io.workers = 0", "/io/workers"),
        ("io.workers = 65", "/io/workers"),
        ("boot.arguments = \"a\\u0000\"", "/boot/arguments"),
        ("vsock.cid = 3", "/vsock/socket"),
        ("vsock = { cid = 2, socket = 'a' }", "/vsock/cid"),
        ("vsock = { cid = 4294967295, socket = 'a' }", "/vsock/cid"),
        ("serial.output = 'file'", "/serial/path"),
        ("serial.path = 'console'", "/serial/path"),
        ("serial.output = 'fifo'", "/serial/path"),
        ("serial.keep = '4KiB'", "/serial/keep"),
        (
            "serial.rate_limit.operations = 1",
            "/serial/rate_limit/operations",
        ),
        (
            "serial = { output = 'none', rate_limit.bandwidth = '1KiB' }",
            "/serial/rate_limit",
        ),
        (
            "rate_limits.all.bandwidth = '0B'",
            "/rate_limits/all/bandwidth",
        ),
        ("rate_limits.'../all' = {}", "/rate_limits/..~1all"),
        ("disks = [{ path = 'a', queues = 0 }]", "/disks/0/queues"),
        ("disks = [{ path = 'a', queues = 65 }]", "/disks/0/queues"),
        (
            "disks = [{ path = 'a', rate_limit.operations = 0 }]",
            "/disks/0/rate_limit/operations",
        ),
        (
            "disks = [{ path = 'a', rate_limit_group = 'all' }]",
            "/disks/0/rate_limit_group",
        ),
        (
            "networks = [{ tap = 'a', send_rate_limit.bandwidth_burst = '1KiB' }]",
            "/networks/0/send_rate_limit/bandwidth_burst",
        ),
        (
            "networks = [{ tap = 'a', receive_rate_limit.operations_burst = 1 }]",
            "/networks/0/receive_rate_limit/operations_burst",
        ),
        (
            "serial = { output = 'fifo', path = 'a', keep = '1MiB' }",
            "/serial/keep",
        ),
        (
            "disks = [{ path = 'a' }, { path = 'b', overlay = 'c', read_only = true }]",
            "/disks/1/overlay",
        ),
        (
            "disks = [{ path = 'a', layers = ['b'] }]",
            "/disks/0/layers",
        ),
        ("disks = [{ path = 'a', size = '1GiB' }]", "/disks/0/size"),
        (
            "disks = [{ path = 'a', overlay = 'b', size = '1000B' }]",
            "/disks/0/size",
        ),
        (
            "disks = [{ path = 'a', overlay = 'b', size = '0B' }]",
            "/disks/0/size",
        ),
        (
            "disks = [{ path = 'a', temporary_overlay = '/b', read_only = true }]",
            "/disks/0/temporary_overlay",
        ),
        (
            "disks = [{ path = 'a', overlay = 'b', temporary_overlay = '/b' }]",
            "/disks/0/temporary_overlay",
        ),
        (
            "disks = [{ path = 'a' }]\nnetworks = [{ tap = 'a', id = 'disk0' }]",
            "/networks/0/id",
        ),
    ] {
        let error = check(&format!("{toml}\nboot.kernel = 'vmlinux'")).unwrap_err();
        assert_eq!(error.pointer(), pointer, "{error}");
    }
}

#[test]
fn values_at_the_limits_are_accepted() {
    for toml in [
        "cpu.count = 255",
        "io.workers = 64",
        "vsock = { cid = 3, socket = 'a' }",
        "vsock = { cid = 4294967294, socket = 'a' }",
        "serial = { output = 'file', path = 'a', keep = '64KiB' }",
        "disks = [{ path = 'a', queues = 64 }]",
        "networks = [{ tap = 'a', queues = 64 }]",
    ] {
        let checked = check(&format!("{toml}\nboot.kernel = 'vmlinux'"));
        assert!(checked.is_ok(), "{toml}: {checked:?}");
    }
    let longest = "a".repeat(63);
    check_name(&longest).unwrap();
    check_name(&format!("{longest}a")).unwrap_err();
}

#[test]
fn the_command_line_contains_the_root_disk_unless_an_initramfs_is_set() {
    let arguments = |toml: &str| {
        let toml = format!("boot.kernel = 'vmlinux'\n{toml}");
        check(&toml).unwrap().kernel_arguments()
    };
    let writable = arguments("disks = [{ path = 'a' }]");
    assert!(writable.ends_with(" root=/dev/vda rw"), "{writable}");
    let read_only =
        arguments("disks = [{ path = 'a', read_only = true }]\nboot.extra_arguments = 'quiet'");
    assert!(
        read_only.ends_with(" root=/dev/vda ro quiet"),
        "{read_only}"
    );
    let initramfs = arguments("disks = [{ path = 'a' }]\nboot.initramfs = 'b'");
    assert!(!initramfs.contains("root="), "{initramfs}");
    let own = arguments("disks = [{ path = 'a' }]\nboot.arguments = 'panic=0'");
    assert_eq!(own, "panic=0");
}

#[test]
fn the_arguments_of_a_unified_kernel_image_precede_the_extra_arguments() {
    let embedded = EmbeddedBoot {
        has_initramfs: true,
        arguments: Some("root=/dev/vda2"),
    };
    let arguments = |toml: &str, embedded| {
        let toml = format!("boot.kernel = 'linux.efi'\ndisks = [{{ path = 'a' }}]\n{toml}");
        check(&toml).unwrap().kernel_arguments_with(embedded)
    };
    let complete = arguments("boot.extra_arguments = 'quiet'", embedded);
    assert!(complete.starts_with("console=ttyS0 "), "{complete}");
    assert!(complete.ends_with(" root=/dev/vda2 quiet"), "{complete}");
    // The initramfs in the file mounts the root filesystem.
    assert!(!complete.contains("root=/dev/vda "), "{complete}");
    let without_initramfs = EmbeddedBoot {
        has_initramfs: false,
        ..embedded
    };
    let without_initramfs = arguments("", without_initramfs);
    assert!(
        without_initramfs.ends_with(" root=/dev/vda rw root=/dev/vda2"),
        "{without_initramfs}"
    );
    let own = "boot.arguments = 'panic=0'\nboot.extra_arguments = 'quiet'";
    assert_eq!(arguments(own, embedded), "panic=0 quiet");
}

#[test]
fn a_field_must_not_occur_twice() {
    let text = br#"{"boot": {"kernel": "/first", "kernel": "/second"}}"#;
    let error = read_json::<VmSpec>(text, UnknownFields::Refuse).unwrap_err();
    assert_eq!(error.pointer(), "/boot/kernel", "{error}");
}

#[test]
fn a_spec_can_contain_descriptors_in_place_of_paths() {
    let spec = |rest: &str| check(&format!("boot.kernel = '/dev/fd/3'\n{rest}"));
    let mut everywhere = spec(
        "networks = [{ tap = '/dev/fd/7' }, { backend = 'user', socket = '/dev/fd/5' }]
        vsock.socket = '/dev/fd/8'
        serial = { output = 'file', path = '/dev/fd/3' }
        [[disks]]
        path = '/dev/fd/10'
        overlay = '/dev/fd/4'
        layers = ['/dev/fd/9', '/dev/fd/11/a/b']",
    )
    .unwrap();
    // A client sends the files in this order.
    let numbers: Vec<_> = everywhere.descriptors().into_iter().collect();
    assert_eq!(numbers, [3, 4, 5, 7, 8, 9, 10, 11]);
    assert_eq!(
        everywhere.absolute_descriptors(),
        Ok(everywhere.descriptors())
    );
    everywhere.resolve_paths(Path::new("/vms/web"));
    assert_eq!(everywhere.descriptors().len(), 8);

    let error = spec("vsock = { socket = '/v', host_ports = { 80 = '/dev/fd/5' } }").unwrap_err();
    assert_eq!(error.pointer(), "/vsock/host_ports/80", "{error}");
    for (disk, place) in [
        (
            "server = { image = 'a' }, path = '/dev/fd/5/socket'",
            "/disks/0/path",
        ),
        (
            "path = '/a.qcow2', format = 'qcow2', overlay = '/o', referenced_files = ['/dev/fd/5/base']",
            "/disks/0/referenced_files",
        ),
    ] {
        let error = spec(&format!("disks = [{{ {disk} }}]")).unwrap_err();
        assert!(error.pointer().starts_with(place), "{error}");
    }
}

#[test]
fn relative_paths_are_resolved_against_the_directory_of_the_file() {
    let mut spec = check(EVERYTHING).unwrap();
    spec.resolve_paths(Path::new("/vms/web"));
    let vsock = spec.vsock.unwrap();
    let paths = [
        spec.boot.kernel.unwrap(),
        spec.boot.initramfs.unwrap(),
        spec.disks[0].path.clone(),
        spec.disks[0].overlay.clone().unwrap(),
        spec.disks[0].layers[0].clone(),
        spec.disks[1].temporary_overlay.clone().unwrap(),
        vsock.socket.unwrap(),
        vsock.host_ports[&5000].clone(),
        spec.serial.path.unwrap(),
        spec.lifecycle.panic_dump.unwrap(),
    ];
    let expected = [
        "/vms/web/vmlinux",
        "/boot/initramfs.cpio",
        "/vms/web/rootfs.ext4",
        "/vms/web/web.overlay",
        "/vms/web/warm.overlay",
        "/vms/web/scratch",
        "/vms/web/vsock.sock",
        "/vms/web/agent.sock",
        "/vms/web/console.log",
        "/vms/web/web.core",
    ];
    assert_eq!(paths, expected.map(PathBuf::from));
}

#[test]
fn the_error_for_a_relative_path_contains_its_location() {
    for (toml, pointer) in [
        ("boot.kernel = 'a'", "/boot/kernel"),
        ("boot.initramfs = 'a'", "/boot/initramfs"),
        ("boot.firmware = 'a'", "/boot/firmware"),
        ("disks = [{ path = '/a' }, { path = 'b' }]", "/disks/1/path"),
        (
            "disks = [{ path = '/a', temporary_overlay = 'b' }]",
            "/disks/0/temporary_overlay",
        ),
        (
            "disks = [{ path = '/a', overlay = 'b' }]",
            "/disks/0/overlay",
        ),
        (
            "disks = [{ path = '/a', overlay = '/b', layer_server.socket = 'c' }]",
            "/disks/0/layer_server/socket",
        ),
        ("vsock.socket = 'a'", "/vsock/socket"),
        (
            "vsock.host_ports = { 5000 = 'a' }",
            "/vsock/host_ports/5000",
        ),
        ("serial.path = 'a'", "/serial/path"),
        ("lifecycle.panic_dump = 'a'", "/lifecycle/panic_dump"),
        (
            "lifecycle.panic_snapshot = 'a'",
            "/lifecycle/panic_snapshot",
        ),
    ] {
        let mut spec = VmSpec::from_toml(toml).unwrap();
        let error = spec.absolute_descriptors().unwrap_err();
        assert_eq!(error.pointer(), pointer);
        spec.resolve_paths(Path::new("/vms"));
        spec.absolute_descriptors().unwrap();
    }
}

/// Generates arbitrary JSON values that contain some valid field names.
fn any_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        "[a-z0-9:]{0,8}|1GiB|raw|file".prop_map(Value::from),
    ];
    let name = "name|boot|kernel|cpu|count|memory|size|disks|path|format|networks|tap|mac|vsock|cid|host_ports|serial|output|[0-9]{1,3}|[a-z/~]{1,4}";
    leaf.prop_recursive(4, 32, 4, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map(name, inner, 0..6).prop_map(|fields| json!(fields)),
        ]
    })
}

proptest! {
    /// The location in an error always exists in the document, unless a field is missing.
    #[test]
    fn the_location_of_an_error_exists(value in any_json()) {
        if let Err(error) = VmSpec::from_value(value.clone()) {
            let is_there = value.pointer(&error.pointer()).is_some();
            prop_assert!(is_there || error.code() == ErrorCode::MissingField, "{}", error);
        }
    }

    #[test]
    fn no_input_causes_a_panic(text: String) {
        let _ = VmSpec::from_toml(&text);
        let _ = VmSpec::from_json(&text);
    }
}
