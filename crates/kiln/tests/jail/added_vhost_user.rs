//! A test of a vhost-user device that is added to a jailed VM.

use std::sync::{Arc, Mutex};

use kiln_sdk::spec::{VhostUserSpec, VhostUserType};
use kiln_vhost_user::{Service, TestBackEnd};

use super::*;

/// The features of the disk: version 1, and `VHOST_USER_F_PROTOCOL_FEATURES`.
const FEATURES: u64 = 1 << 32 | 1 << 30;

/// The jailed process has no access to the path of the socket. After a restart of the back end, the
/// VM connects again with the directory that the client has passed.
#[test]
#[ignore = "needs a lab host"]
fn a_jailed_vm_connects_again_to_a_back_end_outside_the_jail() {
    let root = Root::new();
    let directory = env::temp_dir().join(format!("kiln-jailed-vhost-{}", process::id()));
    fs::create_dir(&directory).unwrap();
    let socket = directory.join("socket");
    // The jailed process has another user.
    let everyone = fs::Permissions::from_mode(0o777);
    fs::set_permissions(&directory, everyone.clone()).unwrap();
    let content = Arc::new(Mutex::new(vec![0; 1 << 20]));
    let start = || {
        let service = Service::Disk(Arc::clone(&content));
        let back_end = TestBackEnd::start(&socket, service, FEATURES);
        fs::set_permissions(&socket, everyone.clone()).unwrap();
        back_end
    };
    let mut back_end = start();
    let jailed = Jailed::start(&root, &mut root.jail());
    let mut request = request(
        "busybox mount -t devtmpfs none /dev; \
         while [ ! -b /dev/vdb ]; do busybox usleep 20000; done; \
         echo first | busybox dd of=/dev/vdb bs=4096 conv=sync,fsync; \
         until busybox dd if=/dev/vdb bs=4096 skip=2 count=1 iflag=direct | \
         busybox grep -q next; do busybox usleep 20000; done; \
         echo second | busybox dd of=/dev/vdb bs=4096 seek=1 conv=sync,fsync",
    );
    request["spec"]["lifecycle"] = json!({ "hotplug": true });
    request["spec"]["memory"]["shared"] = json!(true);
    let vm = ask(&root.api(), "POST", "/v1/vms", &request.to_string());
    assert_eq!(vm["state"], "running", "{vm}");
    let device = VhostUserSpec::new(VhostUserType::Block, &socket);
    let vm = Client::new(root.api()).add_vhost_user("web", device);
    assert_eq!(vm.unwrap().spec.vhost_user.len(), 1);
    wait_until("the guest writes", || {
        content.lock().unwrap().starts_with(b"first")
    });
    drop(back_end);
    back_end = start();
    content.lock().unwrap()[8192..8196].copy_from_slice(b"next");
    wait_until("the guest turns the VM off", || {
        ask(&root.api(), "GET", "/v1/vms/web", "")["state"] == "stopped"
    });
    assert!(content.lock().unwrap()[4096..].starts_with(b"second"));
    assert!(back_end.connection_count() > 0);
    drop((jailed, back_end));
    fs::remove_dir_all(&directory).unwrap();
}
