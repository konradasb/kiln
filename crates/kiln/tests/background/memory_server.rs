//! Tests of restore with a memory server.

use std::fs::{self, File};
use std::thread;
use std::time::Duration;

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
    let path_of_server = socket.clone();
    let server = thread::spawn(move || {
        // The server is restarted. The confined threads of the VM connect to the new socket.
        let mut answers = 0..1;
        let mut client = server.accept().unwrap();
        let lost = client.serve_while(|| answers.next().is_some(), &memory);
        let lost = lost.unwrap();
        drop(client);
        drop(server);
        fs::remove_file(&path_of_server).unwrap();
        thread::sleep(Duration::from_millis(300));
        let server = MemoryServer::listen(path_of_server.as_ref()).unwrap();
        let said = server.accept().unwrap().serve(&memory).unwrap();
        let wanted = |said: &&_| matches!(said, KilnMessage::Want(_));
        assert!(lost.iter().filter(wanted).count() > 1, "{lost:?}");
        // The next client receives a response to its first message, but no memory.
        let mut client = server.accept().unwrap();
        client.greet().unwrap();
        said
    });
    user.kiln(&restore);
    wait_until_it_counts(&user, "web");
    user.kiln(&["rm", "--force", "web"]);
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
    assert!(wants.count() > 0, "{said:?}");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}
