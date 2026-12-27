//! Tests of disks from a disk server through the command line, with confined processes.

use std::fs::{File, OpenOptions};
use std::path::Path;
use std::thread::{self, JoinHandle};

use kiln_disk_protocol::DiskServer;
use kiln_lab_files::lab_root_disk;

use crate::user::{AGENT, User};

/// The size of a piece.
const PIECE_SIZE: u64 = 256 << 10;

/// Reads the whole second disk.
const SUM: &str = "echo 3 >/proc/sys/vm/drop_caches; busybox md5sum </dev/vdb";

/// Serves this number of VMs at the same time. Returns the number of requests of each.
fn serve(socket: &str, cache: &Path, vm_count: usize) -> JoinHandle<Vec<usize>> {
    let listener = DiskServer::listen(socket.as_ref()).unwrap();
    let image = File::open(lab_root_disk()).unwrap();
    let mut options = OpenOptions::new();
    let options = options.read(true).write(true).create_new(true);
    let cache = options.open(cache).unwrap();
    cache.set_len(image.metadata().unwrap().len()).unwrap();
    thread::spawn(move || {
        let (image, cache) = (&image, &cache);
        thread::scope(|scope| {
            let serving = (0..vm_count).map(|_| {
                let mut client = listener.accept().unwrap();
                scope.spawn(move || client.serve(image, cache, PIECE_SIZE).unwrap().len())
            });
            let serving: Vec<_> = serving.collect();
            let counts = serving.into_iter().map(|serving| serving.join().unwrap());
            counts.collect()
        })
    })
}

#[test]
#[ignore = "needs a lab host"]
fn forked_vms_share_a_disk_server() {
    let user = User::new();
    let socket = user.directory.join("disks.sock");
    let socket = socket.to_str().unwrap();
    let overlay = user.directory.to_str().unwrap();
    let disk = format!(
        "--disk=path={socket},temporary_overlay={overlay},server.image=root,\
         server.timeout_ms=60000"
    );
    let how = [
        "run",
        "--detach",
        "--vsock=cid=5",
        "--set=lifecycle.forkable=true",
    ];
    let outcome = user.script_command(&how, "web", AGENT, &[&disk]).output();
    let outcome = String::from_utf8(outcome.unwrap().stderr).unwrap();
    assert!(outcome.contains("KILN-E0423"), "{outcome}");
    assert!(outcome.contains("start the disk server"), "{outcome}");

    let serving = serve(socket, &user.directory.join("cache"), 2);
    user.run_script_with(&how, "web", AGENT, &[&disk]);
    let script = |name: &str, script: &str| user.kiln(&["exec", name, "--", "sh", "-c", script]);
    script("web", "busybox head -c 4096 /dev/vdb >/dev/null");
    user.kiln(&["fork", "web"]);
    script(
        "web-1",
        "echo child | busybox dd of=/dev/vdb bs=512 seek=64 conv=sync,fsync 2>/dev/null",
    );
    let sum = script("web", SUM);
    let read = "busybox dd if=/dev/vdb bs=512 skip=64 count=1 2>/dev/null | busybox head -c 5";
    assert_eq!(script("web-1", read), "child");
    // The confined thread of the child connects to the server itself.
    assert_ne!(script("web-1", SUM), sum);
    let expected = "busybox md5sum </dev/vda";
    assert_eq!(script("web", expected), sum);
    user.kiln(&["rm", "--force", "web", "web-1"]);
    let requests = serving.join().unwrap();
    assert!(requests.iter().all(|count| *count > 0), "{requests:?}");
    user.expect_no_vms();
}
