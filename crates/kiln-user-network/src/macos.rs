//! gvproxy, the userspace network stack on macOS.
//!
//! gvproxy exchanges frames over its standard streams, and ends when they are closed. It trusts the
//! guest more than passt does. Kiln therefore takes these precautions, which decision 0264
//! explains:
//!
//! - The configuration leads all addresses with a special meaning to nowhere. The guest would
//!   otherwise reach the loopback interface of the host.
//! - The guest can reach the interface that controls gvproxy, and could publish any port of the
//!   host with it. A random token, which nobody knows, protects this interface.
//! - A sandbox profile permits only network connections. gvproxy does not confine itself.

mod settings;

#[cfg(test)]
mod hostile_frames;

use std::ffi::OsString;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use kiln_net::FrameStream;
use kiln_spec::{NetworkSpec, PublishedPort};

use crate::installation::path_of_program;
use crate::{UserNetworkError, refused, socket_pair};
use settings::Settings;

/// The program that serves the network.
pub(crate) const PROGRAM: &str = "gvproxy";

/// How to install the program.
pub const INSTALLATION: &str = "download `gvproxy-darwin` 0.9.0 or later from \
     https://github.com/containers/gvisor-tap-vsock/releases, and install it as `gvproxy` in a \
     directory of `PATH`";

/// The program that starts another one with a sandbox profile. It is a part of macOS.
const SANDBOX: &str = "/usr/bin/sandbox-exec";

/// The sandbox profile of gvproxy.
const PROFILE: &str = include_str!("macos/profile.sb");

/// The option for the token, which gvproxy 0.9.0 introduced.
const TOKEN_OPTION: &str = "-api-token-file";

/// The message for a port that is in use.
const PORT_IN_USE: &str = "address already in use";

/// The message of a process without another error when its input ends.
const NO_ERROR: &str = "cannot read size from socket: EOF";

/// The reason for a failure without any message.
const NO_MESSAGE: &str = "it ended without a message";

/// The beginning of the last message of gvproxy.
const LAST_MESSAGE: &str = "gvproxy exiting: ";

/// How long gvproxy may take to start. It takes less than 0.1 s on an idle host.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// The stack size of the thread that waits for the end of a process.
const STACK_SIZE: usize = 64 << 10;

/// Returns whether gvproxy may start if Kiln tries again. `reason` is that of the failure.
pub(crate) fn is_temporary(reason: &str) -> bool {
    reason.contains(PORT_IN_USE) || reason == NO_MESSAGE
}

/// Starts gvproxy once.
pub(crate) fn try_to_start(ports: &[PublishedPort]) -> Result<FrameStream, UserNetworkError> {
    let program = path_of_program().ok_or(UserNetworkError::NotInstalled)?;
    // The sandbox compares paths without symbolic links.
    let program = program.canonicalize().map_err(refused("a process"))?;
    let settings = Settings::new(ports).map_err(refused("the configuration"))?;
    let (near, far) = socket_pair().map_err(refused("a socket"))?;
    let stream = FrameStream::new(near).map_err(refused("a socket"))?;
    let far = OwnedFd::from(far);

    let mut command = command(&program, &settings);
    let output = far.try_clone().map_err(refused("a socket"))?;
    // Nobody reads the messages. A closed pipe would end gvproxy, and the guest could fill a disk
    // with messages in a file.
    command.stdin(far).stdout(output).stderr(Stdio::null());
    let process = command.spawn().map_err(refused("a process"))?;
    // The command owns the far end of the connection, whose end would otherwise not be noticed.
    drop(command);
    wait_in_background(process).map_err(refused("a thread"))?;

    match stream.wait_for_peer(NetworkSpec::GATEWAY, START_TIMEOUT) {
        Ok(()) => Ok(stream),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            let reason = format!("it did not answer within {} s", START_TIMEOUT.as_secs());
            Err(UserNetworkError::Refused(reason))
        }
        Err(_) => Err(cause_of_failure(&program, &settings)),
    }
}

/// Returns whether the installed version has the option for the token.
pub(crate) fn is_recent() -> bool {
    let mut command = Command::new(PROGRAM);
    // The option precedes the one that ends the program, which parses them in this order.
    command.args([TOKEN_OPTION, "/dev/null", "-version"]);
    let output = command.stdin(Stdio::null()).output();
    output.is_ok_and(|output| output.status.success())
}

/// Returns the command that starts gvproxy with its sandbox profile. The process has its own group,
/// because the signals of a terminal are for the VM only.
fn command(program: &Path, settings: &Settings) -> Command {
    let definition = |name: &str, path: &Path| {
        let mut definition = OsString::from(name);
        definition.push("=");
        definition.push(path);
        definition
    };
    let mut command = Command::new(SANDBOX);
    command
        .args(["-p", PROFILE, "-D"])
        .arg(definition("PROGRAM", program))
        .arg("-D")
        .arg(definition("SETTINGS", settings.directory()))
        .arg(program)
        .arg("-config")
        .arg(settings.configuration())
        .arg(TOKEN_OPTION)
        .arg(settings.token())
        .args(["-listen-stdio", "accept"])
        .env_clear()
        .current_dir("/")
        .process_group(0);
    command
}

/// Waits for the end of a process in a thread, so that no zombie remains.
fn wait_in_background(mut process: Child) -> io::Result<()> {
    let thread = thread::Builder::new().name("gvproxy".to_owned());
    thread.stack_size(STACK_SIZE).spawn(move || {
        // The status says nothing: gvproxy returns 0 even after an error.
        let _ = process.wait();
    })?;
    Ok(())
}

/// Returns why gvproxy did not start. It starts again without a connection, which it treats as a
/// closed one, and this time its messages are read.
fn cause_of_failure(program: &Path, settings: &Settings) -> UserNetworkError {
    let output = command(program, settings).stdin(Stdio::null()).output();
    match output {
        Ok(output) => error_in(&String::from_utf8_lossy(&output.stderr)),
        Err(error) => refused("a process")(error),
    }
}

/// Returns the error that the messages of gvproxy describe.
fn error_in(messages: &str) -> UserNetworkError {
    if messages.contains("flag provided but not defined") {
        return UserNetworkError::Outdated;
    }
    let last = messages.rsplit_once(LAST_MESSAGE).map(|(_, last)| last);
    let reason = last.map_or(messages, |last| last.trim_end().trim_end_matches('"'));
    // The first start failed, but not the second.
    if reason.is_empty() || reason.contains(NO_ERROR) {
        return UserNetworkError::Refused(NO_MESSAGE.to_owned());
    }
    let lines: Vec<_> = reason.lines().map(str::trim).collect();
    UserNetworkError::Refused(lines.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_message_of_gvproxy_is_the_reason() {
        let messages = "time=\"2026-12-30T10:10:01Z\" level=error msg=\"gvproxy exiting: listen \
                        tcp 127.0.0.1:8080: bind: address already in use\"\n";
        let error = error_in(messages);
        let UserNetworkError::Refused(reason) = &error else {
            panic!("{error}");
        };
        assert_eq!(
            reason,
            "listen tcp 127.0.0.1:8080: bind: address already in use"
        );
        assert!(is_temporary(reason));
        let error = error_in("sandbox-exec: sandbox_apply: Operation not permitted\n");
        assert_eq!(
            error.to_string(),
            "gvproxy failed to start: sandbox-exec: sandbox_apply: Operation not permitted"
        );
        assert!(!is_temporary(&error.to_string()));
    }

    #[test]
    fn a_failure_without_a_message_has_a_reason() {
        let end_of_input = format!("level=error msg=\"{LAST_MESSAGE}{NO_ERROR}\"\n");
        for messages in ["", &end_of_input] {
            let UserNetworkError::Refused(reason) = error_in(messages) else {
                panic!("{messages}");
            };
            assert_eq!(reason, NO_MESSAGE);
            assert!(is_temporary(&reason));
        }
    }

    #[test]
    fn a_version_without_a_token_is_refused() {
        let messages = "flag provided but not defined: -api-token-file\nUsage of gvproxy:\n";
        assert!(matches!(error_in(messages), UserNetworkError::Outdated));
    }

    #[test]
    fn the_sandbox_accepts_the_profile_and_permits_no_other_program() {
        let settings = Settings::new(&[]).unwrap();
        let program = Path::new("/usr/bin/true");
        let output = command(program, &settings).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        // `env` may start, but not the program in its first argument.
        let mut other = command(Path::new("/usr/bin/env"), &settings);
        let other = other.stdin(Stdio::null()).output().unwrap();
        assert!(!other.status.success(), "{other:?}");
    }
}
