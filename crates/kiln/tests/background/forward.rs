//! Tests of `kiln forward`, which connects to servers in guests without a network card.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::process::{ChildStderr, Stdio};
use std::thread;
use std::time::Duration;

use kiln_lab_files::{LimitedReader, RunningProgram, result_of, wait_until};

use crate::user::User;

/// A guest script with servers on the loopback address: port 7001 returns the size of the data,
/// port 7002 the data, and port 7003 sends without end. Without SYN cookies, a client
/// that exceeds the short accept queue of `nc` tries again, and its connection is not reset.
const SERVERS: &str = "busybox mount -t devtmpfs none /dev; busybox mount -t proc none /proc; \
    busybox ip link set lo up; \
    echo 0 >/proc/sys/net/ipv4/tcp_syncookies; \
    busybox nc -lk -s 127.0.0.1 -p 7001 -e busybox wc -c & \
    busybox nc -lk -s 127.0.0.1 -p 7002 -e busybox cat & \
    busybox nc -lk -s 127.0.0.1 -p 7003 -e busybox yes & exec kiln-agent";

/// A size that exceeds all buffers between the client and the server.
const LARGE: usize = 20_000_000;

/// The time limit for each write to a connection.
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

/// Returns a user with a VM that runs the servers and the guest agent.
fn user_with_servers() -> User {
    let user = User::new();
    user.run_script(&["run", "--detach", "--vsock=cid=5"], "web", SERVERS);
    user
}

/// A running `kiln forward`.
struct Forwarding {
    process: RunningProgram,
    addresses: Vec<SocketAddr>,
}

impl Forwarding {
    /// Forwards free ports of the host to these ports of the guest.
    fn start(user: &User, wait: &str, ports: &[u16]) -> Self {
        let ports: Vec<_> = ports.iter().map(|port| format!("0:{port}")).collect();
        let mut arguments = vec!["forward", wait, "web"];
        arguments.extend(ports.iter().map(String::as_str));
        let mut command = user.command(&arguments);
        let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut process = RunningProgram::start(command).unwrap();
        let lines = BufReader::new(LimitedReader::new(process.stdout.take().unwrap())).lines();
        let addresses = lines.take(ports.len()).map(|line| {
            let line = line.unwrap();
            line.split_once(" -> ").unwrap().0.parse().unwrap()
        });
        let addresses = addresses.collect::<Vec<_>>();
        assert_eq!(addresses.len(), ports.len());
        Self { process, addresses }
    }

    fn connect(&self, index: usize) -> TcpStream {
        let stream = TcpStream::connect(self.addresses[index]).unwrap();
        // Otherwise, a failed test would wait for the thread of a blocked write.
        stream.set_write_timeout(Some(WRITE_TIMEOUT)).unwrap();
        stream
    }

    fn errors(&mut self) -> BufReader<LimitedReader<ChildStderr>> {
        BufReader::new(LimitedReader::new(self.process.stderr.take().unwrap()))
    }
}

impl Drop for Forwarding {
    fn drop(&mut self) {
        // The warnings give the reason of a lost connection.
        if thread::panicking()
            && let Some(mut stderr) = self.process.stderr.take()
        {
            let _ = self.process.kill();
            let mut warnings = String::new();
            let _ = stderr.read_to_string(&mut warnings);
            eprintln!("kiln forward: {warnings}");
        }
    }
}

/// Sends data and its end, and returns the response.
fn exchange(stream: &TcpStream, input: &[u8]) -> Vec<u8> {
    let mut response = Vec::new();
    thread::scope(|scope| {
        scope.spawn(|| {
            { stream }.write_all(input).unwrap();
            stream.shutdown(Shutdown::Write).unwrap();
        });
        let mut reader = LimitedReader::new(stream);
        reader.read_to_end(&mut response).unwrap();
    });
    response
}

#[test]
#[ignore = "needs a lab host"]
fn a_server_receives_and_sends_all_data() {
    let user = user_with_servers();
    let forwarding = Forwarding::start(&user, "--wait=60", &[7001, 7002]);
    let input: Vec<u8> = (0..=250).cycle().take(LARGE).collect();
    let size = exchange(&forwarding.connect(0), &input);
    assert_eq!(size, format!("{LARGE}\n").as_bytes());
    let output = exchange(&forwarding.connect(1), &input);
    assert!(output == input, "{} bytes came back", output.len());
    // More clients at the same time than fit into the queue of the server. The guest drops many of
    // their connections, so the agent must try again.
    thread::scope(|scope| {
        for number in 0..120 {
            let stream = forwarding.connect(1);
            scope.spawn(move || {
                let input = vec![number; 100_000];
                assert_eq!(exchange(&stream, &input), input);
            });
        }
    });
}

#[test]
#[ignore = "needs a lab host"]
fn a_client_waits_for_a_server() {
    let user = user_with_servers();
    // The time limit does not include the boot.
    user.kiln(&["exec", "--wait=60", "web", "--", "true"]);
    let mut forwarding = Forwarding::start(&user, "--wait=1", &[7010]);
    let error = LimitedReader::new(forwarding.connect(0))
        .read(&mut [0])
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionReset);
    let mut warning = String::new();
    forwarding.errors().read_line(&mut warning).unwrap();
    assert!(warning.contains("no program in the guest"), "{warning}");

    let forwarding = Forwarding::start(&user, "--wait=60", &[7010]);
    let stream = forwarding.connect(0);
    let serve = "busybox nc -l -s 127.0.0.1 -p 7010 -e busybox cat >/dev/null 2>&1 &";
    user.kiln(&["exec", "web", "--", "sh", "-c", serve]);
    assert_eq!(exchange(&stream, b"hello"), b"hello");
}

#[test]
#[ignore = "needs a lab host"]
fn an_end_of_the_vm_is_not_the_end_of_the_data() {
    let user = user_with_servers();
    let mut forwarding = Forwarding::start(&user, "--wait=60", &[7003]);
    let mut stream = LimitedReader::new(forwarding.connect(0));
    let mut line = [0; 2];
    stream.read_exact(&mut line).unwrap();
    assert_eq!(&line, b"y\n");
    let reader = thread::spawn(move || {
        let mut content = Vec::new();
        stream.read_to_end(&mut content)
    });
    user.kiln(&["rm", "--force", "web"]);
    let error = result_of("the end of the data", reader).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionReset);
    let mut end = None;
    wait_until("the end of the command", || {
        end = forwarding.process.try_wait().unwrap();
        end.is_some()
    });
    assert!(end.unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn a_used_port_is_reported() {
    let user = user_with_servers();
    let forwarding = Forwarding::start(&user, "--wait=60", &[7001]);
    let ports = format!("{}:7001", forwarding.addresses[0].port());
    user.expect_failure(&["forward", "web", &ports], 3, "KILN-E1001");
}
