//! Termination of AWS hosts, which must not depend on the end of the task.
//!
//! The guard is another process of `xtask`. It holds the read end of a pipe, and terminates the
//! host when the pipe closes. The kernel closes the write end when the task ends for any reason,
//! including Ctrl-C and SIGKILL. The guard is also the only code that terminates the host of a
//! successful task, so every run tests it.

use std::error::Error;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;
use std::{env, mem};

use super::command::{AwsError, request};
use super::texts;

/// The filter for the hosts of the lab.
pub(super) const LAB_HOSTS: &str = "Name=tag:Project,Values=kiln-e2e";

/// The filter for hosts that cost money, or will.
pub(super) const STATES_WITH_COST: &str =
    "Name=instance-state-name,Values=pending,running,stopping,stopped";

/// The time between two attempts to terminate hosts.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// The number of attempts, over at least ten minutes.
const ATTEMPTS: u32 = 300;

/// The number of requests without a host, after which none exists. A host can become visible a few
/// seconds after its launch.
const EMPTY_ANSWERS: u32 = 5;

/// The process that terminates the hosts of a task.
#[derive(Debug)]
pub(super) struct Guard(Child);

impl Guard {
    /// Starts the process for all instances whose client token begins with `token`.
    pub(super) fn start(token: &str) -> io::Result<Self> {
        let process = Command::new(env::current_exe()?)
            .args(["host", "guard", token])
            .stdin(Stdio::piped())
            // The terminal sends the signal of Ctrl-C to the process group of the task.
            .process_group(0)
            .spawn()?;
        Ok(Self(process))
    }

    /// Terminates the hosts, and waits until AWS has confirmed it.
    pub(super) fn terminate(mut self) -> Result<(), Box<dyn Error>> {
        if self.finish()? {
            Ok(())
        } else {
            Err("a host may still be running: see `cargo xtask host list`".into())
        }
    }

    /// Closes the pipe, and returns whether the guard has terminated the hosts.
    fn finish(&mut self) -> io::Result<bool> {
        drop(mem::take(&mut self.0.stdin));
        Ok(self.0.wait()?.success())
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // After `terminate`, this returns the same status again.
        if !matches!(self.finish(), Ok(true)) {
            eprintln!("a host may still be running: see `cargo xtask host list`");
        }
    }
}

/// Runs the guard: waits until the task closes the pipe on the standard input, and terminates its
/// hosts.
pub(crate) fn guard(token: &str) -> Result<(), Box<dyn Error>> {
    // An error is also the end of the pipe.
    let _ = io::stdin().read_to_end(&mut Vec::new());
    terminate(&format!("Name=client-token,Values={token}-*"))
}

/// Terminates all hosts of the lab.
pub(crate) fn stop_all() -> Result<(), Box<dyn Error>> {
    terminate(LAB_HOSTS)
}

/// Terminates the hosts that match a filter, until none is left that costs money.
fn terminate(filter: &str) -> Result<(), Box<dyn Error>> {
    let (mut empty_answers, mut has_terminated, mut failure) = (0, false, None);
    for _ in 0..ATTEMPTS {
        match terminate_once(filter) {
            Ok(hosts) if hosts.is_empty() => empty_answers += 1,
            Ok(hosts) => {
                has_terminated = true;
                report(&format!("terminated: {}", hosts.join(", ")));
            }
            Err(error) => {
                report(&format!("cannot terminate the hosts yet: {error}"));
                failure = Some(error);
            }
        }
        if empty_answers == EMPTY_ANSWERS || (has_terminated && empty_answers > 0) {
            return Ok(());
        }
        thread::sleep(RETRY_INTERVAL);
    }
    Err(failure.map_or_else(|| "the hosts do not terminate".into(), Into::into))
}

/// Requests the termination of the hosts that match a filter, and returns their IDs. AWS stops the
/// billing at this request.
fn terminate_once(filter: &str) -> Result<Vec<String>, AwsError> {
    let hosts = request(&[
        "describe-instances",
        "--filters",
        filter,
        STATES_WITH_COST,
        "--query",
        "Reservations[].Instances[].InstanceId",
    ])?;
    let hosts: Vec<_> = texts(&hosts).map(str::to_owned).collect();
    if !hosts.is_empty() {
        let mut arguments = vec!["terminate-instances", "--instance-ids"];
        arguments.extend(hosts.iter().map(String::as_str));
        request(&arguments)?;
    }
    Ok(hosts)
}

/// Prints a message. The terminal may already be closed, which must not stop the guard.
fn report(message: &str) {
    let _ = writeln!(io::stderr(), "{message}");
}
