//! Tests of the parsing and the validation of specs.

mod boot;
mod changed_values;
mod documentation;
mod errors;
mod formats;
mod networks;
mod paths;

use kiln_units::ByteSize;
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
