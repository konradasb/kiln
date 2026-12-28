//! Guests with pmem devices.

use std::fs::{self, File, OpenOptions};
use std::io::pipe;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_lab_files::lab_root_disk;
use kiln_spec::{OnReboot, PmemSpec, RateLimitSpec, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, Child, ChildVsock, Limited, PausedMachine, StopReason, VmState};
use serde_json::json;

use crate::confined_vm::{ConfinedVm, wait_for};
use crate::forks::{child, confine, end, no_console};
use crate::machine::{run, spec, spec_with_root};
use crate::migration::{migrate, moved};
use crate::overlays::start;
use crate::own_process::{fork, has_run_alone};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, restore_with, save_paused};
use crate::vsock::ask;

/// The size of the images.
const SIZE: u64 = 64 << 20;

/// Mounts the first pmem device with DAX. The kernel refuses this mount if the device cannot map
/// its pages directly.
const MOUNT: &str = "busybox mkdir /tmp/m; busybox mount -t ext4 -o dax=always /dev/pmem0 /tmp/m";

/// The output of a successful command.
pub(crate) const DONE: &str = "\nexit 0\n";

/// Creates a sparse image on persistent storage.
pub(crate) fn image(name: &str, size: u64) -> ScratchFile {
    let image = ScratchFile::on_storage(name);
    File::create(image.path()).unwrap().set_len(size).unwrap();
    image
}

/// Creates an image with an ext4 file system. DAX requires blocks with the size of a page.
pub(crate) fn ext4(name: &str) -> ScratchFile {
    let image = image(name, SIZE);
    let mut command = Command::new("mkfs.ext4");
    let command = command.args(["-q", "-b", "4096"]).arg(image.path());
    assert!(command.status().unwrap().success());
    image
}

/// Returns a device with this image.
pub(crate) fn device(image: &Path, read_only: bool) -> PmemSpec {
    serde_json::from_value(json!({ "path": image, "read_only": read_only })).unwrap()
}

/// Returns a guest that runs commands from this socket.
fn serving(socket: &Path, device: PmemSpec) -> VmSpec {
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(128);
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..VsockSpec::default()
    });
    spec.pmem.push(device);
    spec
}

/// Returns the error for a spec.
fn refusal(mut spec: VmSpec) -> kiln_vmm::MachineError {
    spec.name_devices();
    PausedMachine::new(spec, None).unwrap_err()
}

/// CPU profiles exist only for x86-64.
#[test]
#[ignore = "needs a lab host"]
#[cfg(target_arch = "x86_64")]
fn the_guest_can_address_all_images() {
    // With addresses of 36 bits, the memory ends below 64 GiB.
    let with_image = |name: &str, size: u64| {
        let image = image(name, size);
        let mut spec = spec();
        spec.cpu.profile = Some(serde_json::from_value(json!({ "address_bits": 36 })).unwrap());
        spec.pmem.push(device(image.path(), true));
        (image, spec)
    };
    let (_image, too_large) = with_image("pmem-too-large", 64 << 30);
    let error = refusal(too_large);
    assert_eq!(error.code(), ErrorCode::AddressesTooShort, "{error}");
    let (_image, small) = with_image("pmem-below-the-limit", 32 << 30);
    PausedMachine::new(small, None).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_file_system_with_dax_keeps_its_files_across_reboots() {
    let image = ext4("pmem-dax");
    let directory = Directory::new("pmem-dax");
    let socket = directory.0.join("vsock");
    let mut spec = serving(&socket, device(image.path(), false));
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let vm = ConfinedVm::new(start(spec), ThreadKind::Control);
    assert_eq!(ask(&socket, MOUNT), DONE);
    // A disk writes directly to the image, because fio maps the file as its buffer.
    let copy = "busybox dd if=/dev/zero of=/tmp/m/buffer bs=1M count=2 2>/dev/null; \
                fio --name=x --filename=/dev/vda --readonly --rw=read --bs=2M --size=2M --direct=1 \
                --ioengine=psync --mem=mmapshared:/tmp/m/buffer >/dev/null; \
                busybox cmp -n 2097152 /tmp/m/buffer /dev/vda && busybox sync && echo same";
    assert_eq!(ask(&socket, copy), format!("same\n{DONE}"));
    let _ = ask(
        &socket,
        "echo kiln >/tmp/m/name; busybox umount /tmp/m; busybox reboot -f",
    );
    let mounted = format!("[ -e /tmp/m ] || {{ {MOUNT}; busybox cat /tmp/m/name; }}");
    wait_for(&socket, &mounted, "kiln\n");
    assert_eq!(ask(&socket, "busybox umount /tmp/m"), DONE);
    drop(vm);
    let checked = Command::new("fsck.ext4")
        .args(["-f", "-n"])
        .arg(image.path())
        .output()
        .unwrap();
    assert!(checked.status.success(), "{checked:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn guests_share_a_read_only_image_and_cannot_change_it() {
    // The end of the image is not at the end of a page.
    let image = ScratchFile::on_storage("pmem-shared");
    let content = vec![b'k'; (2 << 20) + 5000];
    fs::write(image.path(), &content).unwrap();
    let directory = Directory::new("pmem-shared");
    let sockets = ["one", "two"].map(|name| directory.0.join(name));
    let guests = sockets.each_ref();
    let guests = guests.map(|socket| start(serving(socket, device(image.path(), true))));
    for socket in &sockets {
        // The device consists of units of 2 MiB, and zeros follow the content.
        let read = "busybox cat /sys/block/pmem0/size; busybox tr -d '\\000' </dev/pmem0 | \
                    busybox tr -d k | busybox wc -c; busybox tr -d '\\000' </dev/pmem0 | \
                    busybox wc -c";
        let expected = format!("8192\n0\n{}\n{DONE}", content.len());
        assert_eq!(ask(socket, read), expected);
        let write = "echo x | busybox dd of=/dev/pmem0 oflag=direct,sync conv=sync 2>/dev/null; \
                     busybox head -c 4 /dev/pmem0";
        let _ = ask(socket, write);
        // Linux copies the data with `stp`. The external abort ends `dd`, but not the VM.
        #[cfg(target_arch = "aarch64")]
        assert_eq!(ask(socket, "echo running"), format!("running\n{DONE}"));
    }
    // A writable device needs the image for itself.
    let writable = refusal(serving(
        &directory.0.join("three"),
        device(image.path(), false),
    ));
    assert_eq!(writable.code(), ErrorCode::DiskInUse, "{writable}");
    drop(guests);
    assert!(fs::read(image.path()).unwrap() == content);
}

#[test]
#[ignore = "needs a lab host"]
fn linux_boots_from_a_pmem_device() {
    let mut spec = spec();
    spec.pmem.push(device(&lab_root_disk(), true));
    let script = "busybox mount -t proc proc /proc; busybox cat /proc/mounts /proc/partitions; \
                  busybox stty sane";
    let arguments = format!("root=/dev/pmem0 ro init=/bin/sh -- -c \"{script}\"");
    let output = run(spec, &arguments);
    assert!(output.contains("/dev/root / ext4 ro"), "{output}");
    assert!(!output.contains(" vda"), "{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_continues_with_its_image() {
    let image = ext4("pmem-saved");
    let directory = Directory::new("pmem-saved");
    let sockets = ["before", "after"].map(|name| directory.0.join(name));
    let mut vm = start(serving(&sockets[0], device(image.path(), false)));
    assert_eq!(ask(&sockets[0], MOUNT), DONE);
    // The guest has not flushed this file.
    assert_eq!(ask(&sockets[0], "echo saved >/tmp/m/name"), DONE);
    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "pmem-snapshot");
    drop(vm);

    let moved = ScratchFile::on_storage("pmem-moved");
    fs::copy(image.path(), moved.path()).unwrap();
    let overrides = |path: &Path| {
        json!({
            "vsock": { "socket": sockets[1] },
            "pmem": { "pmem0": { "path": path } },
        })
    };
    let mut vm = restore_with(&saved, overrides(moved.path())).unwrap();
    vm.act(Action::Resume).unwrap();
    let change = "busybox cat /tmp/m/name; echo changed >/tmp/m/name; busybox sync; \
                  busybox cat /tmp/m/name";
    assert_eq!(ask(&sockets[1], change), format!("saved\nchanged\n{DONE}"));
    drop(vm);
    let content = fs::read(moved.path()).unwrap();
    assert!(content != fs::read(image.path()).unwrap());

    // An image of another size is another device.
    let file = OpenOptions::new().write(true).open(image.path()).unwrap();
    file.set_len(SIZE / 2).unwrap();
    let other = restore_with(&saved, overrides(image.path())).unwrap_err();
    assert_eq!(other.code(), ErrorCode::StateNotRestorable, "{other}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_migrated_guest_continues_with_its_image() {
    let image = ext4("pmem-migrated");
    let directory = Directory::new("pmem-migrated");
    let sockets = ["first", "second"].map(|name| directory.0.join(name));
    let mut source = start(serving(&sockets[0], device(image.path(), false)));
    assert_eq!(ask(&sockets[0], MOUNT), DONE);
    // The guest has not flushed this file.
    assert_eq!(ask(&sockets[0], "echo moved >/tmp/m/name"), DONE);
    let (sent, arrived) = migrate(&mut source, moved(&sockets[1]));
    assert_eq!(sent, Ok(()));
    let _destination = arrived.unwrap();
    let change = "busybox cat /tmp/m/name; echo changed >/tmp/m/name; busybox sync; \
                  busybox cat /tmp/m/name";
    assert_eq!(ask(&sockets[1], change), format!("moved\nchanged\n{DONE}"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_reads_the_image_of_its_parent() {
    if has_run_alone() {
        return;
    }
    let image = ScratchFile::on_storage("pmem-forked");
    fs::write(image.path(), vec![b'k'; 4 << 20]).unwrap();
    let directory = Directory::new("pmem-forked");
    let sockets = ["parent", "child"].map(|name| directory.0.join(name));
    let mut spec = serving(&sockets[0], device(image.path(), true));
    spec.lifecycle.forkable = true;
    let mut vm = start(spec);
    let read = "echo 3 >/proc/sys/vm/drop_caches; busybox tr -d k </dev/pmem0 | busybox wc -c";
    assert_eq!(ask(&sockets[0], read), format!("0\n{DONE}"));

    let (end_reader, end_writer) = pipe().unwrap();
    let vsock = ChildVsock {
        listener: UnixListener::bind(&sockets[1]).unwrap(),
        path: PathBuf::clone(&sockets[1]),
        guest_cid: None,
    };
    let console = no_console();
    let (children, vm) = thread::spawn(move || {
        confine(&vm);
        let child = Child {
            vsock: Some(vsock),
            ..child("child", console, OwnedFd::from(end_reader))
        };
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    })
    .join()
    .unwrap();
    for socket in &sockets {
        assert_eq!(ask(socket, read), format!("0\n{DONE}"));
    }
    // The child keeps its own claim to the image.
    drop(vm);
    let writable = refusal(serving(
        &directory.0.join("other"),
        device(image.path(), false),
    ));
    assert_eq!(writable.code(), ErrorCode::DiskInUse, "{writable}");
    assert_eq!(ask(&sockets[1], read), format!("0\n{DONE}"));
    end(children, end_writer);
}

/// Returns a command that writes to the first device, and syncs it after each of `count` writes.
pub(crate) fn write_with_syncs(count: u32) -> String {
    format!(
        "i=0; while [ $i -lt {count} ]; do i=$((i + 1)); \
         busybox dd if=/dev/zero of=/dev/pmem0 bs=4k count=1 conv=fsync 2>/dev/null; done"
    )
}

#[test]
#[ignore = "needs a lab host"]
fn the_limit_of_syncs_changes_while_the_guest_writes() {
    let image = image("pmem-limited", SIZE);
    let directory = Directory::new("pmem-limited");
    let socket = directory.0.join("vsock");
    let mut limited = device(image.path(), false);
    let once_a_second = RateLimitSpec {
        operations: Some(1),
        operations_burst: Some(1),
        ..RateLimitSpec::default()
    };
    limited.rate_limit = Some(once_a_second);
    let mut vm = start(serving(&socket, limited));
    assert_eq!(ask(&socket, "echo"), format!("\n{DONE}"));
    // With this limit, the syncs would take 30 s.
    let write = write_with_syncs(30);
    let started = Instant::now();
    let writer = thread::spawn({
        let socket = socket.clone();
        move || ask(&socket, &write)
    });
    thread::sleep(Duration::from_millis(2500));
    let before = vm.activity().pmem[0].1;
    assert!((1..10).contains(&before.syncs), "{before:?}");
    let device = Limited::Pmem("pmem0".to_owned());
    vm.change_limit(&device, RateLimitSpec::default()).unwrap();
    let output = writer.join().unwrap();
    assert!(output.ends_with(DONE), "{output}");
    assert!(started.elapsed() < Duration::from_secs(10));
    let (id, after) = &vm.activity().pmem[0];
    assert_eq!(id, "pmem0");
    assert!(after.syncs >= 30, "{after:?}");
    assert!(after.throttled >= Duration::from_secs(1), "{after:?}");
    assert_eq!(after.failures, 0);
    assert_eq!(vm.spec().pmem[0].rate_limit, None);
}

/// On x86-64, KVM retries an access to a missing page forever without returning to the VMM, unless
/// the guest has disabled interrupts. Only the check of the file sizes ends such a VM.
#[test]
#[ignore = "needs a lab host"]
fn a_truncated_image_stops_the_vm() {
    let image = image("pmem-truncated", 4 << 20);
    let directory = Directory::new("pmem-truncated");
    let socket = directory.0.join("vsock");
    let mut vm = start(serving(&socket, device(image.path(), false)));
    assert_eq!(ask(&socket, "echo"), format!("\n{DONE}"));
    let file = OpenOptions::new().write(true).open(image.path());
    file.unwrap().set_len(0).unwrap();
    // The guest does not respond, so the test does not wait for a response.
    thread::spawn(move || ask(&socket, "busybox cat /dev/pmem0 >/dev/null"));
    let started = Instant::now();
    while vm.state() == VmState::Running && started.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(1));
        vm.take_events();
    }
    let stop = vm.stop_cause().unwrap();
    assert_eq!(stop.reason, StopReason::Failed);
    let error = stop.error.as_ref().unwrap();
    assert_eq!(error.code(), ErrorCode::ImageLost, "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn an_unsuitable_image_is_refused() {
    let code = |image: &ScratchFile, read_only| {
        let mut spec = spec_with_root();
        spec.pmem.push(device(image.path(), read_only));
        refusal(spec).code()
    };
    let partial = image("pmem-partial", (4 << 20) + 4096);
    assert_eq!(code(&partial, false), ErrorCode::ImageSizeNotSupported);
    let empty = image("pmem-empty", 0);
    assert_eq!(code(&empty, true), ErrorCode::DiskEmpty);
}
