//! passt, the userspace network stack on Linux.
//!
//! passt forks into the background once it is ready, and confines itself. It exits when Kiln's end
//! of the socket pair is closed.

use std::ffi::OsString;
use std::fmt::Display;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use kiln_net::FrameStream;
use kiln_spec::{NetworkSpec, PortProtocol, PublishedPort};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{FdFlags, fcntl_setfd, retry_on_intr};
use rustix::process::{Pid, PidfdFlags, pidfd_open};

use crate::{START_TIMEOUT, UserNetworkError, refused, socket_pair};

/// The program that serves the network.
pub(crate) const PROGRAM: &str = "passt";

/// How to install the program.
pub const INSTALLATION: &str = "install the package `passt` of the distribution";

/// The message for a port that is in use, which is the text of `EADDRINUSE`.
const PORT_IN_USE: &str = "Address already in use";

/// The release date of the first version that uploads without a stall, as `YYYYMMDD`. Earlier
/// versions wait for a retransmission of the guest each time the host cannot send all data at once.
const FIRST_FAST_VERSION: &str = "20260507";

/// Returns whether passt may start if Kiln tries again. `reason` is that of the failure.
pub(crate) fn is_temporary(reason: &str) -> bool {
    reason.contains(PORT_IN_USE)
}

/// Starts passt once.
pub(crate) fn try_to_start(ports: &[PublishedPort]) -> Result<FrameStream, UserNetworkError> {
    let (near, far) = socket_pair().map_err(refused("a socket"))?;
    let stream = FrameStream::new(near).map_err(refused("a socket"))?;
    let far = OwnedFd::from(far);
    // passt inherits this descriptor under the same number. Another process that starts at the same
    // time may inherit it too. That is harmless: passt reacts to the closing of Kiln's end.
    fcntl_setfd(&far, FdFlags::empty()).map_err(|error| refused("a socket")(error.into()))?;
    let mut command = Command::new(PROGRAM);
    command.args(arguments(far.as_raw_fd(), ports));
    let output =
        output_within(START_TIMEOUT, &mut command).map_err(|error| match error.kind() {
            ErrorKind::NotFound => UserNetworkError::NotInstalled,
            ErrorKind::TimedOut => UserNetworkError::without_answer(),
            _ => refused("a process")(error),
        })?;
    if output.status.success() {
        return Ok(stream);
    }
    let messages = String::from_utf8_lossy(&output.stderr);
    Err(UserNetworkError::Refused(reason(&messages, &output.status)))
}

/// Runs a command, and returns its output. Ends the process if it still runs after `limit`, and
/// fails with [`ErrorKind::TimedOut`].
fn output_within(limit: Duration, command: &mut Command) -> io::Result<Output> {
    command.stdin(Stdio::null());
    let mut process = command
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    match ends_within(limit, &process) {
        // The few messages of passt fit into the pipe, so it does not wait for their reader.
        Ok(true) => process.wait_with_output(),
        ended => {
            // This fails only if the process has just ended.
            let _ = process.kill();
            process.wait()?;
            ended?;
            Err(ErrorKind::TimedOut.into())
        }
    }
}

/// Waits up to `limit` for the end of a process. Returns whether it has ended.
fn ends_within(limit: Duration, process: &Child) -> io::Result<bool> {
    let process = pidfd_open(Pid::from_child(process), PidfdFlags::empty())?;
    let limit = Timespec::try_from(limit).map_err(io::Error::other)?;
    let mut ends = [PollFd::new(&process, PollFlags::IN)];
    Ok(retry_on_intr(|| poll(&mut ends, Some(&limit)))? > 0)
}

/// Returns the arguments of passt. Versions from February 2024 on support all of them.
fn arguments(socket: i32, ports: &[PublishedPort]) -> Vec<OsString> {
    let gateway = NetworkSpec::GATEWAY.to_string();
    let mut arguments = vec![
        "--quiet".to_owned(),
        "--ipv4-only".to_owned(),
        // The host's loopback interface is out of reach for the guest.
        "--no-map-gw".to_owned(),
    ];
    let options = [
        ("--fd", socket.to_string()),
        ("--address", NetworkSpec::GUEST_ADDRESS.to_string()),
        ("--netmask", NetworkSpec::PREFIX.to_string()),
        ("--gateway", gateway.clone()),
        ("--mtu", FrameStream::MTU.to_string()),
        // passt forwards queries to the first name server in the host's `/etc/resolv.conf`, even to
        // one on the loopback interface. With `--dns`, passt would not read that file.
        ("--dns-forward", gateway),
    ];
    for (option, value) in options {
        arguments.extend([option.to_owned(), value]);
    }
    for port in ports {
        let option = match port.protocol {
            PortProtocol::Tcp => "--tcp-ports",
            PortProtocol::Udp => "--udp-ports",
        };
        let PublishedPort {
            address,
            host,
            guest,
            ..
        } = port;
        arguments.extend([option.to_owned(), format!("{address}/{host}:{guest}")]);
    }
    arguments.into_iter().map(OsString::from).collect()
}

/// Extracts the cause of a failure from the output of passt.
fn reason(messages: &str, status: &impl Display) -> String {
    let lines = messages.lines().map(str::trim);
    // passt drops its privileges if it runs as root, and prints a note about it.
    let lines = lines.filter(|line| !line.is_empty() && !line.contains("as root"));
    let reason = lines.collect::<Vec<_>>().join("; ");
    if reason.is_empty() {
        status.to_string()
    } else {
        reason
    }
}

/// Returns whether the installed version is recent enough.
pub(crate) fn is_recent() -> bool {
    let mut command = Command::new(PROGRAM);
    let output = command.arg("--version").stdin(Stdio::null()).output();
    output.map_or(true, |output| {
        is_recent_version(&String::from_utf8_lossy(&output.stdout))
    })
}

/// Returns whether the output of `passt --version` is that of a recent version, or has an unknown
/// format. Versions from 2025 write nothing if the output is a pipe.
fn is_recent_version(output: &str) -> bool {
    // `2026_05_07.1afd4ed`, `0^20260507.g1afd4ed-1.fc44` or `0.0~git20250503.587980c-2`
    let version = output.lines().next().unwrap_or_default().replace('_', "");
    let mut numbers = version.split(|character: char| !character.is_ascii_digit());
    let date = numbers.find(|number| number.len() == FIRST_FAST_VERSION.len());
    date.map_or(!version.is_empty(), |date| date >= FIRST_FAST_VERSION)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_program_that_hangs_at_its_start_is_ended() {
        let start = Instant::now();
        let mut command = Command::new("sleep");
        let error = output_within(Duration::from_millis(50), command.arg("60")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn the_messages_of_a_program_are_returned() {
        let mut command = Command::new("sh");
        let command = command.args(["-c", "echo Listen failed >&2; exit 1"]);
        let output = output_within(START_TIMEOUT, command).unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stderr, b"Listen failed\n");
        let error = output_within(START_TIMEOUT, &mut Command::new("/nothing/passt"));
        assert_eq!(error.unwrap_err().kind(), ErrorKind::NotFound);
    }

    #[test]
    fn ports_become_arguments() {
        let ports = ["8080:80", "udp:0.0.0.0:5353:53"].map(|text| text.parse().unwrap());
        let arguments = arguments(7, &ports);
        let expected = [
            "--tcp-ports",
            "127.0.0.1/8080:80",
            "--udp-ports",
            "0.0.0.0/5353:53",
        ];
        assert!(arguments.ends_with(&expected.map(OsString::from)));
    }

    #[test]
    fn a_reason_has_no_notes_about_privileges() {
        let messages = "Started as root, will change to nobody.\nListen failed\nNo ports\n";
        assert_eq!(
            reason(messages, &"exit status: 1"),
            "Listen failed; No ports"
        );
        assert_eq!(reason("\n", &"exit status: 1"), "exit status: 1");
    }

    #[test]
    fn the_age_of_a_version_is_known_in_the_formats_of_the_distributions() {
        for outdated in [
            "",
            "passt 2026_01_20.386b5f5\n",
            "passt 0^20260120.g386b5f5-1.fc43.x86_64\n",
            "passt 0.0~git20250503.587980c-2\nCopyright Red Hat\n",
        ] {
            assert!(!is_recent_version(outdated), "{outdated}");
        }
        for recent in [
            "passt 2026_05_07.1afd4ed\nCopyright Red Hat\n",
            "passt 0^20261223.g4f22a85-1.fc44.x86_64-pasta\n",
            "passt unknown version\n",
        ] {
            assert!(is_recent_version(recent), "{recent}");
        }
    }
}
