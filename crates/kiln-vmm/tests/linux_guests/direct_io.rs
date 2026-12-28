//! Disks that bypass the page cache of the host.

use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_spec::DiskSpec;
use kiln_vmm::{Action, DiskFiles, Vm};
use serde_json::json;

use crate::confined_vm::{ConfinedVm, wait_for};
use crate::hotplug::{LIST_DISKS, NO_DISKS, hotplug_spec};
use crate::overlays::{serving, start};
use crate::snapshots::{Directory, restore_with, save_paused};
use crate::vsock::ask;

/// Writes requests from 512 bytes to 64 KiB in random order from two vCPUs, and verifies the data.
/// The first run has positions and buffers at multiples of 512 bytes, and the second at multiples
/// of 4096 bytes. In the first run, the areas of the vCPUs meet within a block of 4096 bytes, so
/// both write to this block.
const VERIFY: &str = "for unit in 512 4096; do size=$((4194304 + unit % 4096 * 3)); \
    fio --name=direct --filename=/dev/vdb --direct=1 --ioengine=psync --thread \
    --numjobs=2 --cpus_allowed=0,1 --cpus_allowed_policy=split --size=$size \
    --offset_increment=$size --rw=randwrite --bsrange=$unit-64k --blockalign=$unit \
    --iomem_align=$unit --fsync=64 --verify=crc32c --verify_fatal=1 \
    --randseed=1 2>&1 >/dev/null && echo VERIFIED $unit; done";

/// Prints a checksum of the disk.
const SUM: &str = "echo 3 >/proc/sys/vm/drop_caches; busybox md5sum /dev/vdb";

/// Creates an empty disk of 32 MiB on storage.
fn empty_disk(files: &Directory) -> PathBuf {
    let path = files.0.join("disk");
    File::create(&path).unwrap().set_len(32 << 20).unwrap();
    path
}

/// Checks the answer to [`VERIFY`].
#[track_caller]
fn verify(socket: &Path) {
    let output = ask(socket, VERIFY);
    for unit in ["VERIFIED 512", "VERIFIED 4096"] {
        assert!(output.contains(unit), "no {unit}: {output}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_disks_without_the_page_cache() {
    for is_overlaid in [false, true] {
        let files = Directory::on_storage("direct-io");
        let disk = empty_disk(&files);
        let overlay = files.0.join("overlay");
        let socket = files.0.join("socket");
        let mut spec = serving(&disk, &overlay, &socket);
        spec.cpu.count = 2;
        spec.disks[1].queues = 2;
        spec.disks[1].direct_io = true;
        if !is_overlaid {
            spec.disks[1].overlay = None;
        }
        let mut vm = start(spec);
        verify(&socket);
        let content = ask(&socket, SUM);
        vm.act(Action::Pause).unwrap();
        let saved = save_paused(&mut vm, "direct-io-saved");
        vm.kill();
        drop(vm);

        // The data is the same with and without the page cache.
        for direct_io in [true, false] {
            let _ = fs::remove_file(&socket);
            let overrides = json!({ "disks": { "disk1": { "direct_io": direct_io } } });
            let mut vm = restore_with(&saved, overrides).unwrap();
            vm.act(Action::Resume).unwrap();
            assert_eq!(ask(&socket, SUM), content);
            vm.kill();
        }
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_disk_without_the_page_cache_is_added_to_a_running_guest() {
    let files = Directory::on_storage("direct-io-hotplug");
    let path = empty_disk(&files);
    let (mut spec, socket) = hotplug_spec(&files);
    spec.cpu.count = 2;
    let vm = ConfinedVm::new(start(spec), ThreadKind::HotplugControl);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    let disk = DiskSpec {
        id: Some("extra".to_owned()),
        direct_io: true,
        ..DiskSpec::new(&path)
    };
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    let add = |options: &OpenOptions| {
        let files = DiskFiles {
            image: options.open(&path).unwrap().into(),
            server_directory: None,
            overlay: None,
        };
        let disk = disk.clone();
        vm.call(move |vm: &mut Vm| vm.add_disk(disk, files))
    };
    // The confined process can neither open the file again nor change its flags.
    let refused = add(&options).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DiskNotOpened, "{refused}");
    add(options.custom_flags(libc::O_DIRECT)).unwrap();
    wait_for(&socket, LIST_DISKS, "vdb\n");
    verify(&socket);
}
