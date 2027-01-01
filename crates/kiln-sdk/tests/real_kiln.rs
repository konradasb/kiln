//! Tests with a real Kiln process and Linux guests.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::num::NonZero;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use std::{fs, process, thread};

use kiln_lab_files::{kiln_program, lab_kernel, lab_root_disk};
use kiln_test_files::TestDirectory;
use nix::sched::{CloneFlags, unshare};

use kiln_sdk::spec::{
    BootSpec, DiskSpec, NetworkBackend, NetworkSpec, SerialOutput, SerialSpec, SpecOverrides,
    VmSpec, VsockOverrides, VsockSpec,
};
use kiln_sdk::{
    Child, ChildNetwork, Client, CreateVm, Error, ErrorCode, ForkOptions, LaunchError,
    SnapshotOptions, StopReason, Vm, VmState, connect_to_guest, create_networks,
};

/// Time limit for every wait.
const DEADLINE: Duration = Duration::from_secs(60);

/// vsock port on which the init of the guest runs commands.
const COMMAND_PORT: u32 = 1024;

fn kiln() -> Command {
    Command::new(kiln_program())
}

/// Returns the spec of a VM whose init runs commands over vsock.
fn spec(vsock: &Path) -> VmSpec {
    VmSpec {
        name: Some("web".to_owned()),
        boot: BootSpec {
            kernel: Some(lab_kernel()),
            extra_arguments: Some("init=/sbin/init".to_owned()),
            ..BootSpec::default()
        },
        disks: vec![DiskSpec {
            read_only: true,
            ..DiskSpec::new(lab_root_disk())
        }],
        vsock: Some(VsockSpec {
            socket: Some(vsock.to_owned()),
            ..VsockSpec::default()
        }),
        serial: SerialSpec {
            output: SerialOutput::None,
            path: None,
            ..SerialSpec::default()
        },
        ..VmSpec::default()
    }
}

/// Runs a command in the guest, and returns its output and exit status.
fn run(vsock: &Path, command: &str) -> String {
    let mut stream = connect_to_guest(vsock, COMMAND_PORT, DEADLINE).unwrap();
    writeln!(stream, "{command}").unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut output = String::new();
    stream.read_to_string(&mut output).unwrap();
    output
}

/// Waits until the VM has stopped, and returns it.
fn wait_until_stopped(client: &Client) -> Vm {
    let started = Instant::now();
    loop {
        let vm = client.vm("web").unwrap();
        if vm.state == VmState::Stopped {
            return vm;
        }
        assert!(started.elapsed() < DEADLINE, "the VM did not stop: {vm:?}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_program_runs_commands_in_a_vm() {
    let directory = TestDirectory::new("sdk");
    let vsock = directory.join("vsock");
    let (client, mut process) = Client::launch(&mut kiln(), &directory.join("api")).unwrap();
    let client = client.with_timeout(DEADLINE);

    let spec = spec(&vsock);
    let vm = client.create(&CreateVm::new(spec).started()).unwrap();
    assert_eq!((vm.state, vm.process.id), (VmState::Running, process.id()));
    assert_eq!(run(&vsock, "echo hello"), "hello\n\nexit 0\n");
    assert_eq!(client.pause("web").unwrap().state, VmState::Paused);
    let error = client.start("web").unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::StateNotAllowed));
    assert_eq!(client.resume("web").unwrap().state, VmState::Running);
    assert_eq!(run(&vsock, "echo again"), "again\n\nexit 0\n");

    // A second process cannot use the same socket.
    let taken = Client::launch(&mut kiln(), client.socket().unwrap()).unwrap_err();
    assert!(matches!(taken, LaunchError::SocketInUse { .. }), "{taken}");

    run(&vsock, "busybox reboot -f");
    let vm = wait_until_stopped(&client);
    assert_eq!(vm.stop.unwrap().reason, StopReason::Rebooted);
    client.delete("web").unwrap();
    assert!(process.wait().unwrap().success());
    // The process removed its files when it ended.
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn one_of_two_concurrent_launches_fails() {
    let directory = TestDirectory::new("sdk-concurrent");
    for attempt in 0..20 {
        let socket = directory.join(format!("api{attempt}"));
        let launches = thread::scope(|scope| {
            let launch = || Client::launch(&mut kiln(), &socket);
            let others = [scope.spawn(launch), scope.spawn(launch)];
            others.map(|other| other.join().unwrap())
        });
        let mut served = 0;
        for launched in launches {
            match launched {
                Ok((_, mut process)) => {
                    served += 1;
                    assert!(process.try_wait().unwrap().is_none());
                    process.kill().unwrap();
                    process.wait().unwrap();
                }
                Err(error) => {
                    assert!(matches!(error, LaunchError::SocketInUse { .. }), "{error}");
                }
            }
        }
        assert_eq!(served, 1);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn launch_errors_are_distinguished() {
    let ended = Client::launch(&mut kiln(), Path::new("/nowhere/api")).unwrap_err();
    assert!(matches!(ended, LaunchError::Ended { .. }), "{ended}");
    let mut missing = Command::new("/nowhere/kiln");
    let error = Client::launch(&mut missing, Path::new("/tmp/kiln-none")).unwrap_err();
    assert!(matches!(error, LaunchError::NotStarted { .. }), "{error}");
}

/// A process that is killed at the end of the test.
struct Kiln(process::Child);

impl Drop for Kiln {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_program_restores_a_vm_in_another_process() {
    let directory = TestDirectory::new("sdk-saved");
    let vsock = directory.join("vsock");
    let snapshot = directory.join("snapshot");
    let (client, first) = Client::launch(&mut kiln(), &directory.join("api")).unwrap();
    let mut first = Kiln(first);
    let client = client.with_timeout(DEADLINE);
    client
        .create(&CreateVm::new(spec(&vsock)).started())
        .unwrap();
    assert_eq!(run(&vsock, "echo kept >/tmp/file"), "\nexit 0\n");
    let saved = client
        .create_snapshot("web", &snapshot, &SnapshotOptions::default())
        .unwrap();
    assert_eq!(client.vm("web").unwrap().state, VmState::Running);
    assert_eq!(run(&vsock, "busybox rm /tmp/file"), "\nexit 0\n");
    client.delete("web").unwrap();
    assert!(first.0.wait().unwrap().success());

    let (client, second) = Client::launch(&mut kiln(), &directory.join("other")).unwrap();
    let mut second = Kiln(second);
    let client = client.with_timeout(DEADLINE);
    let format = client.version().unwrap().snapshot_format;
    assert!(format.reads.contains(&format.writes));
    let vsock = directory.join("other-vsock");
    let overrides = SpecOverrides {
        name: Some("other".to_owned()),
        vsock: Some(VsockOverrides {
            socket: Some(vsock.clone()),
            ..VsockOverrides::default()
        }),
        ..SpecOverrides::default()
    };
    let request = CreateVm::from_snapshot(&snapshot, overrides).started();
    let vm = client.create(&request).unwrap();
    assert_eq!((&*vm.name, vm.state), ("other", VmState::Running));
    // The request is idempotent.
    assert_eq!(client.create(&request).unwrap(), vm);
    assert_eq!(run(&vsock, "busybox cat /tmp/file"), "kept\n\nexit 0\n");
    // A restored VM can be saved again.
    let again = directory.join("again");
    assert_ne!(
        client
            .create_snapshot("other", &again, &SnapshotOptions::default())
            .unwrap()
            .id,
        saved.id
    );
    client.delete("other").unwrap();
    assert!(second.0.wait().unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn a_program_forks_a_vm() {
    let directory = TestDirectory::new("sdk-forked");
    let path = |name: &str| directory.join(name);
    // The guest does not use this disk, but its overlays are forked.
    fs::write(path("data"), [0; 4096]).unwrap();
    let mut spec = spec(&path("web.vsock"));
    spec.lifecycle.forkable = true;
    spec.disks.push(DiskSpec {
        overlay: Some(path("overlay")),
        ..DiskSpec::new(path("data"))
    });
    let (client, parent) = Client::launch(&mut kiln(), &path("web.sock")).unwrap();
    let mut parent = Kiln(parent);
    let client = client.with_timeout(DEADLINE);
    client.create(&CreateVm::new(spec).started()).unwrap();
    let write = "echo shared >/tmp/file; echo written >/dev/vdb; busybox sync";
    assert_eq!(run(&path("web.vsock"), write), "\nexit 0\n");

    let child = |name: &str| Child {
        vsock_socket: Some(path(&format!("{name}.vsock"))),
        ..Child::new(name, path(&format!("{name}.sock")))
    };
    let children = vec![child("a"), child("b")];
    let forks = client.fork("web", children, &ForkOptions::default());
    let forks = forks.unwrap();
    assert_eq!(forks.vm.spec.disks[1].overlay, Some(path("overlay.1")));
    let children: Vec<_> = forks.children.into_iter().map(Result::unwrap).collect();
    for (child, overlay) in children.iter().zip(["overlay.2", "overlay.3"]) {
        let vm = child.client.vm(&child.name).unwrap();
        assert_eq!((vm.state, &vm.process), (VmState::Running, &child.process));
        assert_eq!(vm.spec.disks[1].overlay, Some(path(overlay)));
        let vsock = path(&format!("{}.vsock", child.name));
        let read = "busybox cat /tmp/file; busybox head -n 1 /dev/vdb";
        assert_eq!(run(&vsock, read), "shared\nwritten\n\nexit 0\n");
    }
    // The writes of a child are not visible to the others.
    assert_eq!(run(&path("a.vsock"), "echo a >/tmp/file"), "\nexit 0\n");
    let read = run(&path("b.vsock"), "busybox cat /tmp/file");
    assert_eq!(read, "shared\n\nexit 0\n");
    for child in &children {
        child.client.delete(&child.name).unwrap();
    }

    // A child without a vsock socket is refused, and its files are removed.
    let incomplete = Child::new("c", path("c.sock"));
    let refused = client.fork("web", vec![incomplete], &ForkOptions::default());
    assert!(matches!(refused, Err(Error::Problem(_))), "{refused:?}");
    assert!(!path("c.sock").exists() && !path("overlay.4").exists());
    client.delete("web").unwrap();
    assert!(parent.0.wait().unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn children_get_new_networks() {
    // This thread and its child processes have a private network namespace as their host.
    unshare(CloneFlags::CLONE_NEWNET).unwrap();
    let directory = TestDirectory::new("sdk-networks");
    let path = |name: &str| directory.join(name);
    let mut spec = spec(&path("web.vsock"));
    spec.lifecycle.forkable = true;
    spec.networks.push(NetworkSpec {
        backend: NetworkBackend::Automatic,
        ..NetworkSpec::default()
    });
    let (client, parent) = Client::launch(&mut kiln(), &path("web.sock")).unwrap();
    let mut parent = Kiln(parent);
    let client = client.with_timeout(DEADLINE);
    let vm = client.create(&CreateVm::new(spec).started()).unwrap();
    let serve = "busybox nc -lk -p 7000 -e busybox echo HELLO </dev/null >/dev/null 2>&1 &";
    assert_eq!(run(&path("web.vsock"), serve), "\nexit 0\n");

    let card = &vm.spec.networks[0];
    let id = card.id.clone().unwrap();
    let networks = create_networks(&mut kiln(), card, NonZero::new(2).unwrap()).unwrap();
    let children = networks
        .into_iter()
        .zip(["a", "b"])
        .map(|(network, name)| Child {
            vsock_socket: Some(path(&format!("{name}.vsock"))),
            networks: [(id.clone(), ChildNetwork::Open(network))].into(),
            ..Child::new(name, path(&format!("{name}.sock")))
        });
    let forks = client.fork("web", children.collect(), &ForkOptions::default());
    let children = forks.unwrap().children.into_iter().map(Result::unwrap);
    let children: Vec<_> = children.collect();
    let mut addresses = vec![vm.addresses[&id]];
    for child in &children {
        addresses.push(child.client.vm(&child.name).unwrap().addresses[&id]);
    }
    for (index, address) in addresses.iter().enumerate() {
        assert!(!addresses[..index].contains(address), "{addresses:?}");
        let started = Instant::now();
        let mut greeting = String::new();
        while greeting != "HELLO\n" {
            assert!(started.elapsed() < DEADLINE, "no greeting from {address}");
            thread::sleep(Duration::from_millis(5));
            greeting.clear();
            if let Ok(mut stream) = TcpStream::connect((*address, 7000)) {
                let _ = stream.read_to_string(&mut greeting);
            }
        }
    }
    for child in &children {
        child.client.delete(&child.name).unwrap();
    }
    client.delete("web").unwrap();
    assert!(parent.0.wait().unwrap().success());
}
