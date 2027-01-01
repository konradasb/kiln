//! Tests of the paths and descriptors in a spec.

use std::path::{Path, PathBuf};

use super::*;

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

#[test]
fn an_empty_path_is_not_the_current_directory() {
    for (toml, pointer) in [
        ("boot.kernel = ''", "/boot/kernel"),
        ("disks = [{ path = '' }]", "/disks/0/path"),
        ("vsock.socket = ''", "/vsock/socket"),
    ] {
        let kernel = if toml.starts_with("boot") {
            ""
        } else {
            "boot.kernel = '/kernel'"
        };
        let mut spec = VmSpec::from_toml(&format!("{kernel}\n{toml}")).unwrap();
        spec.resolve_paths(Path::new("/vms"));
        let error = spec.validate().unwrap_err();
        assert_eq!(error.pointer(), pointer);
        assert!(error.to_string().ends_with("the path is empty"), "{error}");
    }
}
