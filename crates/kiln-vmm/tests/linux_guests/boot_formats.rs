//! The boot of a machine from each supported format.

use std::{env, fs, process};

use kiln_compressed_kernel::files::{gzip, unified_kernel_image, zboot, zstandard};
use kiln_lab_files::{lab_directory, lab_kernel};
use kiln_unified_kernel::files::efi_program;

use kiln_spec::{DiskSpec, NetworkSpec, VsockSpec};

use crate::machine::{run, run_script, run_spec, spec, spec_with_root};
use crate::network_namespace::enter_with_tap;
use crate::scratch_file::ScratchFile;

/// Prints the driver of each virtio device in Linux.
const LIST_DRIVERS: &str = "busybox mount -t sysfs sys /sys; \
    for device in /sys/bus/virtio/devices/*; do \
    echo DRIVER $(busybox basename $(busybox readlink $device/driver)); done";

#[test]
#[ignore = "needs a lab host"]
fn each_kernel_format_finds_every_device() {
    enter_with_tap("tap2", "10.202.0.1/24");
    let file = ScratchFile::new("formats");
    let path = file.path();
    fs::write(path, vec![0; 1 << 20]).unwrap();
    let mut kernels = vec![lab_kernel()];
    if cfg!(target_arch = "x86_64") {
        kernels.push(lab_directory().join("guest/bzImage-x86_64"));
    }
    for kernel in kernels {
        let mut spec = spec_with_root();
        spec.boot.kernel = Some(kernel.clone());
        spec.cpu.count = 2;
        spec.disks.push(DiskSpec::new(path));
        spec.networks.push(NetworkSpec {
            tap: Some("tap2".to_owned()),
            ..NetworkSpec::default()
        });
        spec.vsock = Some(VsockSpec {
            socket: Some(path.with_extension("vsock")),
            ..Default::default()
        });
        let output = run_script(spec, LIST_DRIVERS);
        let mut drivers: Vec<_> = output
            .lines()
            .filter_map(|line| line.trim().strip_prefix("DRIVER "))
            .collect();
        drivers.sort_unstable();
        let expected = [
            "virtio_blk",
            "virtio_blk",
            "virtio_net",
            "virtio_rng",
            "vmw_vsock_virtio_transport",
        ];
        assert_eq!(drivers, expected, "{}:\n{output}", kernel.display());
    }
}

/// The confined loader thread decompresses these kernels.
#[test]
#[ignore = "needs a lab host"]
fn compressed_kernels_boot_on_aarch64() {
    if cfg!(target_arch = "x86_64") {
        return;
    }
    let image = fs::read(lab_kernel()).unwrap();
    let files = [
        gzip(&image),
        unified_kernel_image(&zboot("zstd", &zstandard(&image))),
    ];
    for content in files {
        let file = ScratchFile::new("compressed");
        fs::write(file.path(), content).unwrap();
        let mut spec = spec_with_root();
        spec.boot.kernel = Some(file.path().to_owned());
        let output = run_script(spec, "echo the kernel has booted");
        assert!(output.contains("the kernel has booted"), "{output}");
    }
}

/// The output of the init in the initramfs.
const GREETING: &str = "the init was loaded with the kernel";

/// This program is also the init. It is statically linked, so it needs no other files.
#[test]
#[ignore = "needs a lab host"]
fn an_init_runs_from_an_initramfs() {
    if process::id() == 1 {
        println!("{GREETING}");
        // Linux panics when the init exits, and drops all pending output.
        std::thread::sleep(std::time::Duration::from_millis(100));
        return;
    }
    let initramfs = ScratchFile::new("init");
    let program = fs::read(env::current_exe().unwrap()).unwrap();
    fs::write(initramfs.path(), archive_with_init(&program)).unwrap();
    let mut spec = spec();
    spec.boot.initramfs = Some(initramfs.path().to_owned());
    let test = "boot_formats::an_init_runs_from_an_initramfs";
    let output = run(spec, &format!("-- --exact {test} --ignored --nocapture"));
    assert!(output.contains(GREETING), "{output}");
}

/// The kernel, the initramfs and the command line are in one file, and the spec adds arguments. The
/// init is the test [`an_init_runs_from_an_initramfs`].
#[test]
#[ignore = "needs a lab host"]
fn a_unified_kernel_image_boots_without_other_files() {
    let kernel = if cfg!(target_arch = "x86_64") {
        lab_directory().join("guest/bzImage-x86_64")
    } else {
        lab_kernel()
    };
    let kernel = fs::read(kernel).unwrap();
    let program = fs::read(env::current_exe().unwrap()).unwrap();
    let initramfs = archive_with_init(&program);
    let sections = [
        (".cmdline", &b"kiln.test=file panic=-1\n"[..]),
        (".initrd", &initramfs),
        (".linux", &kernel),
    ];
    let file = ScratchFile::new("unified");
    fs::write(file.path(), efi_program(b"MZ", &sections)).unwrap();
    let mut spec = spec();
    spec.boot.kernel = Some(file.path().to_owned());
    let test = "boot_formats::an_init_runs_from_an_initramfs";
    let extra = format!("-- --exact {test} --ignored --nocapture");
    spec.boot.extra_arguments = Some(extra.clone());
    let output = run_spec(spec, None);
    assert!(output.contains(GREETING), "{output}");
    let arguments = format!("kiln.test=file panic=-1 {extra}");
    assert!(output.contains(&arguments), "{output}");
}

/// Returns an initramfs archive in the `newc` format with `/init`.
fn archive_with_init(program: &[u8]) -> Vec<u8> {
    let mut archive = Vec::new();
    for (name, mode, content) in [("init", 0o100_755, program), ("TRAILER!!!", 0, &[])] {
        let mut fields = [0; 13];
        fields[1] = mode;
        fields[4] = 1;
        fields[6] = content.len();
        fields[11] = name.len() + 1;
        archive.extend(b"070701");
        for field in fields {
            archive.extend(format!("{field:08x}").bytes());
        }
        for bytes in [format!("{name}\0").as_bytes(), content] {
            archive.extend(bytes);
            archive.resize(archive.len().next_multiple_of(4), 0);
        }
    }
    archive
}
