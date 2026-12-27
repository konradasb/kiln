//! Disks with several queues.

use std::fs::File;

use kiln_spec::MemoryLoad;
use kiln_vmm::Action;

use crate::overlays::{serving, start};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// The number of vCPUs, and of queues that Linux uses.
const VCPUS: u32 = 2;

/// Writes 8 MiB from each vCPU at the same time, flushes regularly, and verifies the data.
pub(crate) const WRITE: &str = "fio --name=queues --filename=/dev/vdb --direct=1 --ioengine=psync --thread \
    --numjobs=2 --cpus_allowed=0,1 --cpus_allowed_policy=split --size=8m --offset_increment=8m \
    --rw=randwrite --bs=4k --fsync=64 --verify=crc32c --verify_fatal=1 --randseed=1 \
    >/dev/null 2>&1 && echo VERIFIED";

#[test]
#[ignore = "needs a lab host"]
fn linux_uses_a_queue_for_each_vcpu() {
    let files = Directory::new("several-queues");
    let disk = ScratchFile::new("several-queues-disk");
    let image = File::create(disk.path()).unwrap();
    image.set_len(32 << 20).unwrap();
    let socket = files.0.join("socket");
    let mut spec = serving(disk.path(), &files.0.join("overlay"), &socket);
    spec.cpu.count = VCPUS;
    spec.io.workers = VCPUS;
    // More queues than vCPUs. Linux does not enable the others.
    spec.disks[1].queues = VCPUS + 1;
    let mut vm = start(spec);
    let queues = ask(&socket, "busybox ls /sys/block/vdb/mq | busybox wc -l");
    assert!(queues.starts_with(&format!("{VCPUS}\n")), "{queues}");
    let write_and_verify = || {
        let output = ask(&socket, WRITE);
        assert!(output.contains("VERIFIED"), "{output}");
    };
    write_and_verify();
    // Reads only.
    let sum = || {
        ask(
            &socket,
            "echo 3 >/proc/sys/vm/drop_caches; busybox md5sum /dev/vdb",
        )
    };
    let content = sum();

    // The queues continue in a restored VM.
    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "several-queues-saved");
    vm.kill();
    drop(vm);
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    assert_eq!(sum(), content);
    write_and_verify();
}
