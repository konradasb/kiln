//! Tests of the kernel, the firmware and the kernel arguments in a spec.

use std::path::Path;

use super::*;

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
