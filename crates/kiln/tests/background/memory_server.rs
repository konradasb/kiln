//! Tests of restore with a memory server.

use std::fs::{self, File};
use std::thread;

use kiln_memory_protocol::{KilnMessage, MemoryServer};

use crate::snapshots::wait_until_it_counts;
use crate::user::{COUNT, User};

#[test]
#[ignore = "needs a lab host"]
fn a_memory_server_provides_the_memory() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let (snapshot, socket) = (path("snapshot"), path("memory.sock"));
    user.kiln(&["snapshot", "create", "web", &snapshot]);
    user.kiln(&["rm", "--force", "web"]);
    let memory_path = format!("{snapshot}/memory");
    let memory = File::open(&memory_path).unwrap();
    fs::remove_file(&memory_path).unwrap();
    let restore = ["snapshot", "restore", "--memory-server", &socket, &snapshot];
    user.expect_failure(&restore, 1, "KILN-E0508");

    let server = MemoryServer::listen(socket.as_ref()).unwrap();
    let server = thread::spawn(move || {
        let said = server.accept().unwrap().serve(&memory).unwrap();
        // The second client receives a response to its first message, but no memory.
        let mut client = server.accept().unwrap();
        client.greet().unwrap();
        said
    });
    user.kiln(&restore);
    wait_until_it_counts(&user, "web");
    user.kiln(&["rm", "--force", "web"]);
    // The threads of the VM are confined.
    let mut paused = restore.to_vec();
    paused.extend(["--paused", "--memory-timeout=5"]);
    user.kiln(&paused);
    let _ = user.try_kiln(&["resume", "web"]);
    let vm = user.wait_for_state("web", "stopped");
    assert_eq!(vm["stop"]["reason"], "failed", "{vm}");
    assert!(vm.to_string().contains("KILN-E0508"), "{vm}");
    let said = server.join().unwrap();
    let wants = said
        .iter()
        .filter(|said| matches!(said, KilnMessage::Want(_)));
    assert!(wants.count() > 1, "{said:?}");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}
