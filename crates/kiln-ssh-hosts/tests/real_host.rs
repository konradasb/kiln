//! A test with the `ssh` program and the SSH configuration of the user, and a host with this
//! version of Kiln. The variable `KILN_TEST_SSH_HOST` contains its destination:
//!
//! ```sh
//! KILN_TEST_SSH_HOST=root@10.0.0.2 cargo test -p kiln-ssh-hosts --test real_host -- --ignored
//! ```
//!
//! The test starts a process on the host that waits for a VM, and removes it. It needs no KVM.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(
    clippy::print_stdout,
    reason = "the durations are a result of the test"
)]

use std::process::{Command, id};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use kiln_error_codes::ErrorCode;
use kiln_ssh_hosts::{Host, HostError, HostList, SshProgram, end_connections};

/// The time limit for commands on the host.
const LIMIT: Option<Duration> = Some(Duration::from_secs(60));

/// The number of requests whose duration is measured.
const REQUEST_COUNT: u32 = 20;

/// A process on the host that waits for a VM. It is removed on drop.
struct WaitingProcess<'host> {
    host: &'host Host,
    name: String,
}

impl Drop for WaitingProcess<'_> {
    fn drop(&mut self) {
        let removed = self.host.run(&["rm", "--", &self.name], LIMIT);
        assert!(removed.is_ok() || thread::panicking(), "{removed:?}");
    }
}

/// Returns the number of relays for a VM on the host.
fn relay_count(destination: &str, name: &str) -> usize {
    // The brackets prevent that the pattern matches the shell of this command.
    let pattern = format!("pgrep -f 'relay --[a]nnounce -- {name}'");
    let output = Command::new("ssh")
        .args(["--", destination, &pattern])
        .output();
    output.unwrap().stdout.split(|byte| *byte == b'\n').count() - 1
}

#[test]
#[ignore = "needs a host in KILN_TEST_SSH_HOST"]
fn a_real_host_is_used() {
    // The suite for lab hosts runs all ignored tests, also without this variable.
    let Ok(destination) = env::var("KILN_TEST_SSH_HOST") else {
        println!("skipped: KILN_TEST_SSH_HOST is not set");
        return;
    };
    let file = env::temp_dir().join(format!("kiln-real-host-{}.json", id()));
    let mut list = HostList::read(&file, SshProgram::of_user()).unwrap();
    list.add("real", destination.parse().unwrap()).unwrap();
    let host = list.host("real").unwrap();
    fs::remove_file(file).unwrap();

    println!("{:?}", host.status().unwrap());
    host.vms().unwrap();
    // The argument arrives unchanged at the end of all shells.
    let hostile = "$(id); 'a' \\ \"b\"\n* ~";
    let Err(HostError::Failed { problems, .. }) = host.vm(hostile) else {
        panic!("the VM exists");
    };
    assert_eq!(problems[0].code, ErrorCode::VmNotFound.to_string());
    assert!(problems[0].detail.contains(hostile), "{problems:?}");

    let name = format!("ssh-test-{}", id());
    host.run(&["serve", "--detach", "--name", &name], LIMIT)
        .unwrap();
    let process = WaitingProcess { host: &host, name };
    let client = host
        .client(&process.name)
        .with_timeout(Duration::from_secs(30));
    let started = Instant::now();
    for _ in 0..REQUEST_COUNT {
        assert_eq!(client.vms().unwrap().len(), 0);
    }
    println!("{:?} for each request", started.elapsed() / REQUEST_COUNT);
    end_connections();
    let deadline = Instant::now() + Duration::from_secs(10);
    while relay_count(&destination, &process.name) > 0 {
        assert!(Instant::now() < deadline, "a relay remains on the host");
        thread::sleep(Duration::from_millis(100));
    }
}
