//! VMs with passed file descriptors for disks, networks and sockets.

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;

use kiln_error_codes::ErrorCode;
use kiln_lab_files::{lab_kernel, lab_root_disk};
use kiln_spec::{MemoryLoad, NetworkSpec, OnStop, SavedClock, SerialOutput, SpecOverrides};
use kiln_vmm::{Action, PassedFiles, Provisions, SavedVm, Tap, Vm};
use serde_json::json;

use crate::network_namespace::enter_with_tap;
use crate::overlays::{READ, empty_disk, serving, write};
use crate::scratch_file::ScratchFile;
use crate::snapshots::save_paused;
use crate::vsock::ask;

/// Returns these files, with numbers that differ from the actual descriptors.
fn passed<const COUNT: usize>(files: [(u32, OwnedFd); COUNT]) -> Provisions {
    Provisions {
        files: PassedFiles::from_iter(files),
        ..Provisions::default()
    }
}

/// Opens a file for reading and writing.
fn open(path: &Path) -> File {
    let mut options = OpenOptions::new();
    options.read(true).write(true).open(path).unwrap()
}

/// Checks that the guest reaches the host through its tap device.
fn check_network(socket: &Path) {
    let output = ask(
        socket,
        "busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up; \
         busybox ping -c 1 -W 5 10.200.0.1",
    );
    assert!(output.contains("1 packets received"), "{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_uses_passed_files() {
    enter_with_tap("tap0", "10.200.0.1/24");
    let [disk, overlay, socket] = [
        empty_disk("passed-disk"),
        ScratchFile::new("passed-overlay"),
        ScratchFile::new("passed-socket"),
    ];
    let console = ScratchFile::new("passed-console");
    // This process has no descriptors with these numbers.
    let mut spec = serving(
        Path::new("/dev/fd/9000"),
        overlay.path(),
        Path::new("/dev/fd/9001"),
    );
    spec.disks[1].overlay = None;
    spec.disks[0].path = "/dev/fd/9002".into();
    spec.boot.kernel = Some("/dev/fd/9003".into());
    spec.networks.push(NetworkSpec {
        tap: Some("/dev/fd/9004".to_owned()),
        ..NetworkSpec::default()
    });
    spec.serial.output = SerialOutput::File;
    spec.serial.path = Some("/dev/fd/9005".into());
    spec.lifecycle.on_stop = Some(OnStop::Stay);
    let root = File::open(lab_root_disk()).unwrap();
    let kernel = File::open(lab_kernel()).unwrap();
    let files = passed([
        (9000, open(disk.path()).into()),
        (9001, UnixListener::bind(socket.path()).unwrap().into()),
        (9002, root.into()),
        (9003, kernel.into()),
        (9004, Tap::open("tap0", 1).unwrap().into_files().0),
        (9005, File::create(console.path()).unwrap().into()),
    ]);
    let mut vm = Vm::new(spec.clone(), files).unwrap();
    vm.act(Action::Start).unwrap();
    check_network(socket.path());
    ask(socket.path(), &write("written"));
    let mut content = [0; 7];
    open(disk.path()).read_exact_at(&mut content, 0).unwrap();
    assert_eq!(&content, b"written");
    let log = std::fs::read_to_string(console.path()).unwrap();
    assert!(log.contains("Linux version"), "{log}");

    // The snapshot contains the same numbers, which are no longer valid.
    vm.act(Action::Pause).unwrap();
    let directory = save_paused(&mut vm, "passed-vm");
    drop(vm);
    let mut saved = SavedVm::open(&directory.0).unwrap();
    let error = saved.override_spec(&SpecOverrides::default()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidValue, "{error}");

    // The overlay is also a file.
    std::fs::remove_file(socket.path()).unwrap();
    let overrides = SpecOverrides::from_value(json!({
        "boot": { "kernel": lab_kernel() },
        "disks": {
            "disk0": { "path": lab_root_disk() },
            "disk1": { "path": "/dev/fd/9000" },
        },
        "networks": { "net0": { "tap": "/dev/fd/9001" } },
        "serial": { "output": "none" },
        "vsock": { "socket": socket.path() },
    }));
    let mut saved = SavedVm::open(&directory.0).unwrap();
    saved.override_spec(&overrides.unwrap()).unwrap();
    let files = passed([
        (9000, open(disk.path()).into()),
        (9001, Tap::open("tap0", 1).unwrap().into_files().0),
    ]);
    let restored = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, files);
    let mut vm = restored.unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(socket.path(), READ), "written\nexit 0\n");
    check_network(socket.path());
}

#[test]
#[ignore = "needs a lab host"]
fn an_overlay_and_its_disk_can_be_passed() {
    let base = empty_disk("passed-base");
    let [overlay, socket] = ["passed-new-overlay", "overlay-socket"].map(ScratchFile::new);
    File::create(overlay.path()).unwrap();
    let mut spec = serving(
        Path::new("/dev/fd/9000"),
        Path::new("/dev/fd/9001"),
        socket.path(),
    );
    let fifo = ScratchFile::new("passed-fifo");
    let made = Command::new("mkfifo").arg(fifo.path()).status().unwrap();
    assert!(made.success());
    let mut reader = open(fifo.path());
    spec.serial.output = SerialOutput::Fifo;
    spec.serial.path = Some("/dev/fd/9002".into());
    // Each file is opened only once, and the disk is read-only.
    let files = || {
        passed([
            (9000, File::open(base.path()).unwrap().into()),
            (9001, open(overlay.path()).into()),
            (9002, open(fifo.path()).into()),
        ])
    };
    for expected in ["", "written"] {
        let mut vm = Vm::new(spec.clone(), files()).unwrap();
        vm.act(Action::Start).unwrap();
        let content = ask(socket.path(), READ);
        assert!(content.starts_with(expected), "{content}");
        ask(socket.path(), &write("written"));
        assert!(reader.read(&mut [0; 16]).unwrap() > 0);
        vm.kill();
    }
    assert_eq!(std::fs::read(base.path()).unwrap(), vec![0; 1 << 20]);

    // An overlay must be writable, regardless of the permissions of this process for its path.
    let files = passed([
        (9000, File::open(base.path()).unwrap().into()),
        (9001, File::open(overlay.path()).unwrap().into()),
        (9002, open(fifo.path()).into()),
    ]);
    let error = Vm::new(spec.clone(), files).unwrap_err();
    assert_eq!(error.code(), ErrorCode::DiskNotOpened, "{error}");
    let error = Vm::new(spec, None).unwrap_err();
    assert!(error.to_string().contains("was not passed"), "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_file_of_the_wrong_type_is_refused() {
    let null = || File::open("/dev/null").unwrap();
    let five = || Path::new("/dev/fd/9000");
    let mut tap = serving(Path::new("/dev/null"), Path::new("/"), Path::new("/"));
    tap.disks.clear();
    tap.vsock = None;
    let mut vsock = tap.clone();
    let mut disk = tap.clone();
    tap.networks.push(NetworkSpec {
        tap: Some("/dev/fd/9000".to_owned()),
        ..NetworkSpec::default()
    });
    disk.disks.push(kiln_spec::DiskSpec::new(five()));
    vsock.vsock = Some(kiln_spec::VsockSpec {
        socket: Some(five().to_owned()),
        ..kiln_spec::VsockSpec::default()
    });
    for (spec, code) in [
        (tap, ErrorCode::TapNotAllowed),
        (vsock, ErrorCode::VsockSocketNotMade),
        (disk, ErrorCode::DiskNotOpened),
    ] {
        let error = Vm::new(spec, passed([(9000, null().into())])).unwrap_err();
        assert_eq!(error.code(), code, "{error}");
    }
}
