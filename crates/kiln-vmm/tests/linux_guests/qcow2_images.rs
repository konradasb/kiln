//! Guests on disks with qcow2 images.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::pipe;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::thread;

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_image_formats::writer::{Cluster, Qcow2Settings, Qcow2Writer};
use kiln_lab_files::lab_root_disk;
use kiln_snapshot::SavedDisk;
use kiln_spec::{DiskFormat, DiskSpec, SerialOutput, VmSpec, VsockSpec};
use kiln_vmm::{Action, Child, ChildVsock, DiskFiles, HotplugError, NewOverlay, SnapshotFiles, Vm};
use serde_json::json;

use crate::confined_vm::{ConfinedVm, wait_for};
use crate::forks::{child, confine, end, no_console};
use crate::machine::spec_with_root;
use crate::overlays::start;
use crate::own_process::{fork, has_run_alone};
use crate::snapshots::{Directory, outcome, restore_with};
use crate::vsock::ask;

/// The exponent of the cluster size, which is the default of QEMU: 64 KiB.
const CLUSTER_BITS: u32 = 16;

/// The size of a cluster.
const CLUSTER: usize = 1 << CLUSTER_BITS;

/// Writes the root filesystem of the lab to a qcow2 image. Neighbouring clusters are compressed, in
/// the image, and only in the raw file, which is the backing file. The clusters are in reverse order,
/// so that a read of several clusters needs several requests.
fn write_root_image(path: &Path) {
    let raw_path = lab_root_disk();
    let raw = File::open(&raw_path).unwrap();
    let size = raw.metadata().unwrap().size();
    let image = File::create_new(path).unwrap();
    let name = raw_path.file_name().unwrap().to_str().unwrap();
    let settings = Qcow2Settings {
        cluster_bits: CLUSTER_BITS,
        size,
        backing: Some((name.to_owned(), "raw".to_owned())),
        ..Qcow2Settings::default()
    };
    let mut writer = Qcow2Writer::new(&image, None, settings);
    let mut content = vec![0; CLUSTER];
    for index in (0..size / u64::try_from(CLUSTER).unwrap()).rev() {
        raw.read_exact_at(&mut content, index << CLUSTER_BITS)
            .unwrap();
        if content.iter().all(|byte| *byte == 0) {
            writer.write(index, Cluster::Zeros).unwrap();
            continue;
        }
        match index % 3 {
            0 => writer.write(index, Cluster::Compressed(&content)).unwrap(),
            1 => writer.write(index, Cluster::Data(&content)).unwrap(),
            _ => {}
        }
    }
    writer.finish().unwrap();
}

/// Returns a VM that runs commands, with its root filesystem in a qcow2 image.
fn spec_on(image: &Path, overlay: PathBuf, socket: PathBuf) -> VmSpec {
    let mut spec = spec_with_root();
    spec.disks[0] = DiskSpec {
        format: DiskFormat::Qcow2,
        referenced_files: vec![lab_root_disk()],
        overlay: Some(overlay),
        ..DiskSpec::new(image)
    };
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket),
        ..VsockSpec::default()
    });
    spec
}

/// Runs a command in the guest, which must succeed. Returns its output.
fn run(socket: &Path, command: &str) -> String {
    let answer = ask(socket, command);
    assert!(answer.ends_with("exit 0\n"), "{answer}");
    answer.replace("exit 0\n", "")
}

/// Writes a text to a file on the root filesystem.
fn note(socket: &Path, text: &str) {
    run(
        socket,
        &format!("busybox mount -o remount,rw /; echo {text} >/note; busybox sync"),
    );
}

/// Reads the text of [`note`] from the disk.
fn noted(socket: &Path) -> String {
    let read = "echo 3 >/proc/sys/vm/drop_caches; busybox cat /note";
    run(socket, read).trim_end().to_owned()
}

/// The checksum of a large program in the guest, which has not changed since the conversion.
const SUM: &str = "echo 3 >/proc/sys/vm/drop_caches; busybox md5sum /bin/busybox";

#[test]
#[ignore = "needs a lab host"]
fn linux_boots_from_a_qcow2_image_with_an_overlay() {
    if has_run_alone() {
        return;
    }
    let directory = Directory::new("qcow2-root");
    let at = |name: &str| directory.0.join(name);
    let image = at("root.qcow2");
    write_root_image(&image);
    let before = fs::read(&image).unwrap();
    let mut spec = spec_on(&image, at("first.overlay"), at("parent"));
    spec.lifecycle.forkable = true;
    let mut vm = start(spec);
    let sum = run(&at("parent"), SUM);
    note(&at("parent"), "earlier");

    // A snapshot with the writes of the guest.
    let saved = Directory::new("qcow2-snapshot");
    let disk = File::create(saved.0.join(SavedDisk::file_name("disk0"))).unwrap();
    let files = SnapshotFiles {
        disks: BTreeMap::from([("disk0".to_owned(), disk)]),
        ..saved.files()
    };
    vm.save(files).unwrap();
    let description = outcome(&mut vm).unwrap();
    assert_eq!(description.disks.len(), 1);

    let (end_reader, end_writer) = pipe().unwrap();
    let overlay = |name: &str| NewOverlay::create(&at(&format!("{name}.overlay"))).unwrap();
    let vsock = ChildVsock {
        listener: UnixListener::bind(at("child")).unwrap(),
        path: at("child"),
        guest_cid: None,
    };
    let (of_child, of_parent) = (overlay("child"), overlay("parent"));
    let console = no_console();
    let (children, vm) = thread::spawn(move || {
        confine(&vm);
        let child = Child {
            vsock: Some(vsock),
            overlays: vec![of_child],
            ..child("child", console, end_reader.into())
        };
        let forked = fork(&mut vm, vec![child], vec![of_parent]).unwrap();
        let children = forked.children.into_iter().map(Result::unwrap);
        (children.chain(forked.settler).collect::<Vec<_>>(), vm)
    })
    .join()
    .unwrap();
    assert_eq!(noted(&at("child")), "earlier");
    note(&at("parent"), "parent");
    note(&at("child"), "child");
    assert_eq!(noted(&at("parent")), "parent");
    assert_eq!(noted(&at("child")), "child");
    assert_eq!(run(&at("child"), SUM), sum);
    end(children, end_writer);
    drop(vm);

    let overrides = json!({
        "vsock": { "socket": at("restored") },
        "disks": { "disk0": { "overlay": at("restored.overlay") } },
    });
    let mut restored = restore_with(&saved, overrides).unwrap();
    restored.act(Action::Resume).unwrap();
    assert_eq!(noted(&at("restored")), "earlier");
    assert_eq!(run(&at("restored"), SUM), sum);
    // Kiln never writes to the image.
    assert!(fs::read(&image).unwrap() == before);
}

#[test]
#[ignore = "needs a lab host"]
fn a_qcow2_disk_is_added_to_a_running_guest() {
    let directory = Directory::new("qcow2-hotplug");
    let at = |name: &str| directory.0.join(name);
    let mut spec = spec_with_root();
    spec.lifecycle.hotplug = true;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(at("socket")),
        ..VsockSpec::default()
    });
    let image = File::create_new(at("extra.qcow2")).unwrap();
    let settings = Qcow2Settings {
        size: 3 << CLUSTER_BITS,
        ..Qcow2Settings::default()
    };
    let mut writer = Qcow2Writer::new(&image, None, settings);
    let clusters = b"ab".map(|byte| vec![byte; CLUSTER]);
    writer.write(0, Cluster::Compressed(&clusters[0])).unwrap();
    writer.write(2, Cluster::Data(&clusters[1])).unwrap();
    writer.finish().unwrap();

    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let vm = ConfinedVm::new(vm, ThreadKind::HotplugControl);
    let add = |referenced_files: Vec<PathBuf>| {
        let disk = DiskSpec {
            read_only: true,
            format: DiskFormat::Qcow2,
            referenced_files,
            ..DiskSpec::new(at("extra.qcow2"))
        };
        let files = DiskFiles {
            image: File::open(at("extra.qcow2")).unwrap().into(),
            server_directory: None,
            overlay: None,
        };
        vm.call(move |vm| vm.add_disk(disk, files))
    };
    let refused = add(vec![lab_root_disk()]).unwrap_err();
    assert!(
        matches!(refused, HotplugError::ReferencedFiles),
        "{refused}"
    );
    assert_eq!(refused.code(), ErrorCode::InvalidValue);
    add(Vec::new()).unwrap();
    wait_for(&at("socket"), "busybox head -c 5 /dev/vdb", "aaaaa");
    let last = ask(&at("socket"), "busybox tail -c 5 /dev/vdb");
    assert!(last.starts_with("bbbbb"), "{last}");
}
