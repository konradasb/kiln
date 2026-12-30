//! Latency of a fork from the API request, for a client that has prepared the files of the child.
//! Only Kiln can fork a running VM.
//!
//! `live_fork` measures the `kiln fork` command instead, including its start and the creation of
//! the files.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::forkable_parent::{ForkError, GUEST_TIMEOUT, MemoryUse, PARENT, Parent};
use crate::guest::Launcher;
use crate::http::ApiSocket;
use crate::quantity::Quantity;
use crate::scratch::ScratchDirectory;
use crate::series::Series;
use crate::trace::{self, KernelTrace};
use crate::vmm::{GuestSize, Vmm};
use crate::vsock::CommandServer;

/// The idle time of a VM before each timed request. In practice, a VM that waits for work is idle,
/// and the host has lowered the clock frequency of its CPUs.
const IDLE_TIME: Duration = Duration::from_millis(100);

/// Whether the guest of a child starts immediately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Start {
    /// The guest starts with the child.
    Immediate,
    /// The guest starts when the child is resumed.
    OnResume,
}

/// The latency of a child, from the request that starts its guest.
struct Latency {
    /// The time to the first instruction.
    running: Duration,
    /// The time to the first answer on vsock.
    answering: Duration,
}

/// Measures, in milliseconds, the fork of a guest that has used 200 of its 512 MiB, and the resume
/// of a child that was forked in advance.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, ForkError> {
    let trace = KernelTrace::start(&["kvm/kvm_entry"]).map_err(ForkError::Trace)?;
    let quantities = [
        Quantity::milliseconds("Fork: API request to child running, 512 MiB"),
        Quantity::milliseconds("Fork: API request to child answering on vsock, 512 MiB"),
        Quantity::milliseconds("Fork: resume request to paused child running, 512 MiB"),
        Quantity::milliseconds("Fork: resume request to paused child answering on vsock, 512 MiB"),
    ];
    let series = Series::interleaved(quantities, vmms, runs, |_| {
        let parent = Parent::boot(launcher, GuestSize::DEFAULT, MemoryUse::Loaded)?;
        // Each sample is the first fork of a parent, as in `live_fork`.
        let forked = fork(&parent, &trace, Start::Immediate)?;
        drop(parent);
        let parent = Parent::boot(launcher, GuestSize::DEFAULT, MemoryUse::Loaded)?;
        let resumed = fork(&parent, &trace, Start::OnResume)?;
        Ok::<_, ForkError>(
            [
                forked.running,
                forked.answering,
                resumed.running,
                resumed.answering,
            ]
            .map(|latency| latency.as_secs_f64() * 1000.0),
        )
    })?;
    Ok(series.into())
}

/// Forks a VM into one child, measures the guest of the child, and kills it.
fn fork(parent: &Parent<'_>, trace: &KernelTrace, start: Start) -> Result<Latency, ForkError> {
    let scratch = ScratchDirectory::create(parent.launcher.scratch_parent())?;
    let files = ChildFiles::create(scratch.path()).map_err(ForkError::Files)?;
    let registered = parent.runtime_directory().join("kiln").join(PARENT);
    let api = ApiSocket::connect(&registered.join("api.sock"))?;
    let path = format!("/v1/vms/{PARENT}/forks");
    let body = json!({
        "children": [{
            "name": "child",
            "listener": { "fd": 0 },
            "stdin": { "fd": 2 }, "stdout": { "fd": 3 }, "stderr": { "fd": 4 },
            "vsock": { "socket": files.vsock, "listener": { "fd": 1 } },
        }],
        "start": start == Start::Immediate,
    });
    let restart_when_idle = || {
        thread::sleep(IDLE_TIME);
        trace.restart().map_err(ForkError::Trace)
    };
    restart_when_idle()?;
    let mut started = Instant::now();
    let response = api.request_with_files("POST", &path, &body, &files.sent)?;
    // The child must be the only listener.
    drop(files.sent);
    let child = Child(ApiSocket::connect(&files.api)?);
    if start == Start::OnResume {
        restart_when_idle()?;
        started = Instant::now();
        child.0.request("POST", "/v1/vms/child/resume", None)?;
    }
    let guest = CommandServer {
        vmm: Vmm::Kiln,
        socket: files.vsock,
    };
    let answered = guest.wait(GUEST_TIMEOUT);
    let answering = started.elapsed();
    answered.map_err(|source| ForkError::Guest {
        vm: "child".to_owned(),
        source,
    })?;
    Ok(Latency {
        running: time_to_first_entry(trace, &response)?,
        answering,
    })
}

/// A child, which is killed on drop. No command finds it, because its files are not in the runtime
/// directory.
struct Child(ApiSocket);

impl Drop for Child {
    fn drop(&mut self) {
        if let Err(error) = self.0.request("DELETE", "/v1/vms/child", None) {
            eprintln!("cannot remove the child of a fork: {error}");
        }
    }
}

/// Returns the time from the request to the first VM entry of the child in this response.
fn time_to_first_entry(trace: &KernelTrace, response: &str) -> Result<Duration, ForkError> {
    let forks: Value = serde_json::from_str(response).unwrap_or_default();
    let process = forks.pointer("/children/0/process/id");
    let process = process
        .and_then(Value::as_u64)
        .ok_or_else(|| ForkError::NoProcess(response.to_owned()))?;
    let tasks = PathBuf::from(format!("/proc/{process}/task"));
    let trace = trace.read().map_err(ForkError::Trace)?;
    let seconds = trace::seconds_to_first_entry(&trace, |thread| tasks.join(thread).exists());
    let seconds = seconds.ok_or_else(|| ForkError::Incomplete {
        child: "child".to_owned(),
    })?;
    Ok(Duration::from_secs_f64(seconds))
}

/// The files that a client creates for a child.
struct ChildFiles {
    /// The path of the API socket.
    api: PathBuf,
    /// The path of the vsock socket.
    vsock: PathBuf,
    /// The files to send with the request: both listeners, and the three standard streams.
    sent: Vec<File>,
}

impl ChildFiles {
    /// Creates the files in this directory.
    fn create(directory: &Path) -> std::io::Result<Self> {
        let [api, vsock] = ["api.sock", "vsock.sock"].map(|name| directory.join(name));
        let mut sent = Vec::new();
        for socket in [&api, &vsock] {
            sent.push(File::from(OwnedFd::from(UnixListener::bind(socket)?)));
        }
        sent.push(File::open("/dev/null")?);
        let log = File::create(directory.join("log"))?;
        sent.extend([log.try_clone()?, log]);
        Ok(Self { api, vsock, sent })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::{env, fs, process};

    use super::*;

    #[test]
    fn a_child_is_killed_on_drop() {
        let path = env::temp_dir().join(format!("kiln-bench-child-{}", process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            // The first connection checks that the process listens.
            let stream = listener.incoming().nth(1).unwrap().unwrap();
            let mut request = String::new();
            BufReader::new(&stream).read_line(&mut request).unwrap();
            (&stream)
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .unwrap();
            request
        });
        drop(Child(ApiSocket::connect(&path).unwrap()));
        assert_eq!(server.join().unwrap(), "DELETE /v1/vms/child HTTP/1.1\r\n");
        fs::remove_file(path).unwrap();
    }
}
