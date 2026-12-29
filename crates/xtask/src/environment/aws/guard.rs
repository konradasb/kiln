//! Termination of AWS hosts, which must not depend on the end of the task.
//!
//! A [`Guard`] terminates the host. It is also the only code that terminates the host of a
//! successful task.

use std::error::Error;
use std::io;
use std::thread;
use std::time::Duration;

use super::super::guard::{Guard, report, wait_for_end_of_task};
use super::command::{AwsError, request};
use super::project::Project;
use super::texts;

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

/// Starts the guard for all instances whose client token begins with `token`.
pub(super) fn start(token: &str) -> io::Result<Guard> {
    let warning = "a host may still be running: see `cargo xtask host list`";
    Guard::start(&["guard", token], warning, None)
}

/// Runs the guard: waits until the task closes the pipe on the standard input, and terminates its
/// hosts.
pub(crate) fn guard(token: &str) -> Result<(), Box<dyn Error>> {
    wait_for_end_of_task();
    terminate(&format!("Name=client-token,Values={token}-*"))
}

/// Terminates all hosts of the project.
pub(crate) fn stop_all() -> Result<(), Box<dyn Error>> {
    terminate(&Project::from_environment()?.hosts_filter())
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
