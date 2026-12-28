//! Guest memory that is added while the back end of a vhost-user device is connected.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use kiln_spec::PmemSpec;
use kiln_units::ByteSize;
use kiln_vhost_user::TestBackEnd;
use kiln_vmm::NewSizes;

use crate::confined_vm::{PATIENCE, wait_for};
use crate::hotplug::{hotplug_spec, start};
use crate::pmem::{self, DONE, ext4};
use crate::pmem_hotplug::{mount_new, unmount};
use crate::snapshots::Directory;
use crate::vhost_user::{FEATURES, SAME, WRITE, device, disk};
use crate::vsock::ask;

/// Returns a command that reads 2 MiB of the vhost-user disk to a file in this mounted image with
/// direct I/O, and prints whether they are equal.
fn copy_to(directory: &str) -> String {
    format!(
        "busybox dd if=/dev/zero of=/tmp/{directory}/buffer bs=1M count=2 2>/dev/null; \
         fio --name=x --filename=/dev/vdb --readonly --rw=read --bs=2M --size=2M --direct=1 \
         --ioengine=psync --mem=mmapshared:/tmp/{directory}/buffer >/dev/null; \
         busybox cmp -n 2097152 /tmp/{directory}/buffer /dev/vdb && echo same"
    )
}

/// Returns the spec of a pmem device that a guest has from the start.
fn first(image: &Path) -> PmemSpec {
    PmemSpec {
        id: Some("first".to_owned()),
        ..pmem::device(image, false)
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_back_end_accesses_the_images_of_pmem_devices() {
    let files = Directory::new("vhost-user-images");
    let (at_start, added) = (ext4("vhost-user-first"), ext4("vhost-user-added"));
    let path = files.0.join("disk");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let (mut spec, socket) = hotplug_spec(&files);
    spec.vhost_user.push(device("block", &path));
    spec.pmem.push(first(at_start.path()));
    let vm = start(spec);
    assert_eq!(ask(&socket, WRITE), SAME);
    assert_eq!(
        ask(&socket, &mount_new("first")),
        format!("mounted\n{DONE}")
    );
    assert_eq!(ask(&socket, &copy_to("first")), format!("same\n{DONE}"));
    for _ in 0..3 {
        vm.add_pmem("extra", added.path(), false).unwrap();
        wait_for(&socket, &mount_new("added"), "mounted");
        assert_eq!(ask(&socket, &copy_to("added")), format!("same\n{DONE}"));
        ask(&socket, &unmount("added"));
        // The removal unlocks the image, although the back end had a file descriptor of it.
        vm.remove_pmem("extra", &["first"]);
    }
    assert_eq!(ask(&socket, &copy_to("first")), format!("same\n{DONE}"));
    ask(&socket, &unmount("first"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_back_end_accesses_added_memory() {
    let files = Directory::new("vhost-user-growth");
    let path = files.0.join("disk");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.size = ByteSize::from_mib(256);
    spec.memory.max = Some(ByteSize::from_gib(2));
    spec.vhost_user.push(device("block", &path));
    let vm = start(spec);
    assert_eq!(ask(&socket, WRITE), SAME);
    let size = ByteSize::from_mib(1536);
    let sizes = NewSizes {
        memory: Some(size),
        ..NewSizes::default()
    };
    vm.call(move |vm| vm.resize(sizes)).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while vm.call(|vm| vm.memory_size()) != size {
        assert!(Instant::now() < deadline, "the memory does not grow");
        thread::sleep(Duration::from_millis(5));
    }
    // Linux prefers the added memory for this file and the buffers of the transfers. The file alone
    // exceeds the boot memory.
    let fill = "busybox mount -o remount,size=1G /tmp && \
                busybox dd if=/dev/zero of=/tmp/large bs=1M count=512 2>/dev/null";
    assert_eq!(ask(&socket, fill), DONE);
    assert_eq!(ask(&socket, WRITE), SAME);
}
