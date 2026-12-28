//! A test of a pmem device that is added to a jailed VM.

use std::os::unix::fs::FileExt;

use kiln_sdk::spec::PmemSpec;

use super::*;

/// The jailed process has no access to the path of the image, and does not own the image.
#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_gets_a_pmem_device() {
    let root = Root::new();
    let path = env::temp_dir().join(format!("kiln-jailed-pmem-{}", process::id()));
    let mut options = File::options();
    let options = options.read(true).write(true).create_new(true);
    let image = options.open(&path).unwrap();
    image.set_len(2 << 20).unwrap();
    let jailed = Jailed::start(&root, &mut root.jail());
    let mut request = request(
        "busybox mount -t devtmpfs none /dev; \
         while [ ! -b /dev/pmem0 ]; do busybox usleep 20000; done; \
         echo written | busybox dd of=/dev/pmem0 bs=4096 conv=sync,fsync",
    );
    request["spec"]["lifecycle"] = json!({ "hotplug": true });
    let vm = ask(&root.api(), "POST", "/v1/vms", &request.to_string());
    assert_eq!(vm["state"], "running", "{vm}");
    let device = PmemSpec {
        id: None,
        path: path.clone(),
        read_only: false,
        rate_limit: None,
    };
    let added = Client::new(root.api()).add_pmem("web", device);
    fs::remove_file(&path).unwrap();
    assert_eq!(added.unwrap().spec.pmem.len(), 1);
    wait_until("the guest turns the VM off", || {
        ask(&root.api(), "GET", "/v1/vms/web", "")["state"] == "stopped"
    });
    let mut content = [0; 8];
    image.read_exact_at(&mut content, 0).unwrap();
    assert_eq!(&content, b"written\n");
    drop(jailed);
}
