//! Client for the command server of a guest over vsock.
//!
//! All VMMs connect the vsock device of the guest to a Unix socket on the host. The first line from
//! the client contains the port, and a line in response confirms the connection. The syntax differs
//! between the VMMs.

use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use crate::vmm::Vmm;

/// The port of the command server of `kiln-test-guest`.
const COMMAND_PORT: u32 = 1024;

/// The time between two attempts.
const RETRY_INTERVAL: Duration = Duration::from_micros(200);

/// The time limit of the first attempt. A request can be lost during a restore, and would otherwise
/// block forever.
const FIRST_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(100);

/// The command server of a guest.
#[derive(Debug)]
pub(crate) struct CommandServer {
    /// The VMM of the guest.
    pub(crate) vmm: Vmm,
    /// The Unix socket of the vsock device.
    pub(crate) socket: PathBuf,
}

impl CommandServer {
    /// Waits until the guest answers a ping, for at most about twice `timeout`.
    ///
    /// Each unanswered ping doubles the time limit of the next one. An abandoned connection still
    /// causes work in the guest, so with a constant limit, a slow guest might never catch up.
    pub(crate) fn wait(&self, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        let mut attempt_timeout = FIRST_ATTEMPT_TIMEOUT;
        loop {
            // A ping requires no work in the guest.
            match self.run("ping", attempt_timeout) {
                Ok(_) => return Ok(()),
                Err(error) if Instant::now() > deadline => return Err(error),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    attempt_timeout = attempt_timeout.saturating_mul(2);
                }
                Err(_) => thread::sleep(RETRY_INTERVAL),
            }
        }
    }

    /// Pings the guest until it has answered a ping that was sent after `is_over` was set. Returns
    /// the longest time between two answers. Each answer can take at most `timeout`.
    pub(crate) fn longest_silence(
        &self,
        timeout: Duration,
        is_over: impl Fn() -> bool,
    ) -> io::Result<Duration> {
        let mut longest = Duration::ZERO;
        let mut last_answer = Instant::now();
        loop {
            let is_last = is_over();
            self.wait(timeout)?;
            longest = longest.max(last_answer.elapsed());
            last_answer = Instant::now();
            if is_last {
                return Ok(longest);
            }
        }
    }

    /// Runs a shell command in the guest and returns its output. `timeout` limits the time without
    /// output.
    pub(crate) fn run(&self, command: &str, timeout: Duration) -> io::Result<String> {
        let mut stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(timeout))?;
        let mut replies = BufReader::new(stream.try_clone()?);
        let (request, welcome) = match self.vmm {
            Vmm::Kiln => ("connect", "connected"),
            // The VMM appends the port that it chose for the host.
            Vmm::Firecracker | Vmm::CloudHypervisor => ("CONNECT", "OK "),
        };
        writeln!(stream, "{request} {COMMAND_PORT}")?;
        let mut line = String::new();
        replies.read_line(&mut line)?;
        if !line.starts_with(welcome) {
            return Err(io::Error::other(format!("unexpected reply {line:?}")));
        }
        stream.write_all(format!("{command}\n").as_bytes())?;
        read_reply(replies)
    }
}

/// Reads the output of a command, up to the line with its exit status.
fn read_reply(mut replies: impl BufRead) -> io::Result<String> {
    let mut output = String::new();
    loop {
        let start = output.len();
        if replies.read_line(&mut output)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let code = output
            .get(start..)
            .and_then(|line| line.strip_prefix("exit "));
        match code.map(str::trim_end) {
            Some("0") => {
                output.truncate(start);
                return Ok(output);
            }
            Some(_) => return Err(io::Error::other(output)),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::net::UnixListener;
    use std::{env, fs, process};

    use super::*;

    /// Waits for a guest that refuses the first connection, with this syntax.
    fn wait_for(vmm: Vmm, request: &'static str, welcome: &'static str) {
        let name = format!("kiln-bench-vsock-{}-{}", vmm.name(), process::id());
        let socket = env::temp_dir().join(name);
        let listener = UnixListener::bind(&socket).unwrap();
        let guest = thread::spawn(move || {
            // A VMM closes the connection if no program listens on the port yet.
            drop(listener.accept().unwrap());
            let (mut stream, _) = listener.accept().unwrap();
            let mut requests = BufReader::new(stream.try_clone().unwrap()).lines();
            assert_eq!(requests.next().unwrap().unwrap(), request);
            stream.write_all(welcome.as_bytes()).unwrap();
            assert_eq!(requests.next().unwrap().unwrap(), "ping");
            stream.write_all(b"exit 0\n").unwrap();
        });
        let server = CommandServer { vmm, socket };
        server.wait(Duration::from_secs(5)).unwrap();
        guest.join().unwrap();
        fs::remove_file(&server.socket).unwrap();
    }

    #[test]
    fn a_refused_connection_is_retried() {
        wait_for(Vmm::Firecracker, "CONNECT 1024", "OK 5\n");
        wait_for(Vmm::Kiln, "connect 1024", "connected\n");
    }

    #[test]
    fn a_guest_that_answers_slowly_can_catch_up() {
        let name = format!("kiln-bench-vsock-slow-{}", process::id());
        let socket = env::temp_dir().join(name);
        let listener = UnixListener::bind(&socket).unwrap();
        // The guest also answers the connections that the client has abandoned.
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                thread::sleep(FIRST_ATTEMPT_TIMEOUT * 3);
                let _ = stream.write_all(b"connected\nexit 0\n");
                // The client needs the connection until it has sent its request.
                let _ = io::copy(&mut stream, &mut io::sink());
            }
        });
        let vmm = Vmm::Kiln;
        let server = CommandServer { vmm, socket };
        server.wait(Duration::from_secs(5)).unwrap();
        fs::remove_file(&server.socket).unwrap();
    }

    #[test]
    fn the_longest_silence_is_the_slowest_answer() {
        const PAUSE: Duration = Duration::from_millis(50);
        let name = format!("kiln-bench-vsock-silence-{}", process::id());
        let socket = env::temp_dir().join(name);
        let listener = UnixListener::bind(&socket).unwrap();
        let guest = thread::spawn(move || {
            for number in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                if number == 2 {
                    thread::sleep(PAUSE);
                }
                stream.write_all(b"connected\nexit 0\n").unwrap();
                // The request is read first, because the client would otherwise see a connection
                // reset.
                io::copy(&mut stream, &mut io::sink()).unwrap();
            }
        });
        let vmm = Vmm::Kiln;
        let server = CommandServer { vmm, socket };
        let asked = Cell::new(0);
        let is_over = || asked.replace(asked.get() + 1) == 4;
        let silence = server
            .longest_silence(Duration::from_secs(5), is_over)
            .unwrap();
        assert!(silence >= PAUSE, "{silence:?}");
        guest.join().unwrap();
        fs::remove_file(&server.socket).unwrap();
    }

    #[test]
    fn a_reply_ends_with_its_exit_status() {
        assert_eq!(
            read_reply(&b"one\ntwo\n\nexit 0\n"[..]).unwrap(),
            "one\ntwo\n\n"
        );
        let failure = read_reply(&b"not found\n\nexit 127\n"[..]).unwrap_err();
        assert!(failure.to_string().contains("not found"));
        assert!(read_reply(&b"cut off"[..]).is_err());
    }
}
