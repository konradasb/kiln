//! Tests of restore with a memory server.

use std::fs::{self, File};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use kiln_lab_files::result_of;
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
    let said = result_of("the end of the memory server", server);
    let wants = said
        .iter()
        .filter(|said| matches!(said, KilnMessage::Want(_)));
    assert!(wants.count() > 0, "{said:?}");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_answers_while_a_pause_waits_for_the_memory_server() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 20\r\n");
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let (snapshot, socket) = (path("snapshot"), path("memory.sock"));
    user.kiln(&["snapshot", "create", "web", &snapshot]);
    user.kiln(&["rm", "--force", "web"]);
    let memory = File::open(format!("{snapshot}/memory")).unwrap();
    let server = MemoryServer::listen(socket.as_ref()).unwrap();
    let is_silent = Arc::new(AtomicBool::new(false));
    let silence = Arc::clone(&is_silent);
    let server = thread::spawn(move || {
        let mut client = server.accept().unwrap();
        let can_answer = || !silence.load(Ordering::Relaxed);
        client.serve_while(can_answer, &memory).unwrap();
        // The connection stays open until the VM closes it.
        while client.receive().is_ok_and(|message| message.is_some()) {}
    });
    user.kiln(&[
        "snapshot",
        "restore",
        "--memory-server",
        &socket,
        "--memory-timeout=15",
        // Otherwise, the resume itself waits for memory if the snapshot is older than 1 s: Kiln
        // then reports the time since the snapshot in the memory of the guest.
        "--clock=continue",
        "--paused",
        &snapshot,
    ]);
    // The devices have the memory that they need for the restore. The guest waits for its memory.
    is_silent.store(true, Ordering::Relaxed);
    user.kiln(&["resume", "web"]);
    thread::sleep(Duration::from_millis(500));
    thread::scope(|scope| {
        // On x86_64, the pause does not wait. On aarch64, the end of the VM ends the wait.
        let pause = scope.spawn(|| user.try_kiln(&["pause", "web"]));
        thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        let state = user.inspect("web")["state"].clone();
        println!("the VM is {state} during the pause");
        assert!(started.elapsed() < Duration::from_secs(3));
        user.kiln(&["rm", "--force", "web"]);
        // A device that waits for memory can delay the end until the time limit.
        assert!(started.elapsed() < Duration::from_secs(30));
        let pause = pause.join().unwrap();
        println!("the pause: {pause:?}");
    });
    let () = result_of("the end of the memory server", server);
    user.expect_no_vms();
}
