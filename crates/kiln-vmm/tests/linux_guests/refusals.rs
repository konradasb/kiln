//! Invalid specs, and their error codes.

use std::path::PathBuf;

use kiln_error_codes::ErrorCode;
use kiln_spec::{DiskSpec, NetworkSpec, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::PausedMachine;

use crate::machine::{spec, spec_with_root};
use crate::network_namespace::enter_with_tap;

/// Returns the error code for a spec.
fn code_of(mut spec: VmSpec) -> ErrorCode {
    spec.name_devices();
    let error = PausedMachine::new(spec, None).unwrap_err();
    println!("{}: {error}", error.code());
    error.code()
}

/// Returns a spec with a change.
fn with(change: impl FnOnce(&mut VmSpec)) -> VmSpec {
    let mut spec = spec();
    change(&mut spec);
    spec
}

#[test]
#[ignore = "needs a lab host"]
fn invalid_specs_have_specific_error_codes() {
    let nowhere = || PathBuf::from("/nowhere/file");
    let network = |tap: &str| NetworkSpec {
        tap: Some(tap.to_owned()),
        ..NetworkSpec::default()
    };
    enter_with_tap("tap1", "10.201.0.1/24");
    let mut first = spec_with_root();
    first.networks.push(network("tap1"));
    first.name_devices();
    let first = PausedMachine::new(first, None).unwrap();
    assert!(first.spec().networks[0].mac.is_some());

    let root = first.spec().disks[0].path.clone();
    let cases = [
        (VmSpec::default(), ErrorCode::MissingField),
        (
            with(|spec| spec.boot.kernel = Some(nowhere())),
            ErrorCode::KernelNotRead,
        ),
        (
            with(|spec| spec.boot.initramfs = Some(nowhere())),
            ErrorCode::KernelNotRead,
        ),
        (
            with(|spec| spec.boot.kernel = Some(root.clone())),
            ErrorCode::KernelNotSupported,
        ),
        (
            with(|spec| spec.memory.size = ByteSize::from_mib(8)),
            ErrorCode::GuestMemoryTooSmall,
        ),
        (
            with(|spec| spec.disks.push(DiskSpec::new(nowhere()))),
            ErrorCode::DiskNotOpened,
        ),
        (
            with(|spec| spec.disks.push(DiskSpec::new("/dev/null"))),
            ErrorCode::NotADisk,
        ),
        // The first machine reads the disk, and this one would write to it.
        (
            with(|spec| spec.disks.push(DiskSpec::new(&root))),
            ErrorCode::DiskInUse,
        ),
        (
            with(|spec| spec.networks.push(network("nowhere"))),
            ErrorCode::NoTap,
        ),
        (
            with(|spec| spec.networks.push(network("tap1"))),
            ErrorCode::TapInUse,
        ),
        (
            with(|spec| {
                spec.vsock = Some(VsockSpec {
                    socket: Some(nowhere()),
                    ..Default::default()
                });
            }),
            ErrorCode::VsockSocketNotMade,
        ),
        (
            with(|spec| {
                spec.serial.output = SerialOutput::File;
                spec.serial.path = Some(nowhere());
            }),
            ErrorCode::ConsoleNotOpened,
        ),
    ];
    for (spec, expected) in cases {
        assert_eq!(code_of(spec), expected);
    }
}
