//! The process of the exporter.
//!
//! The process is a fork and not a separate program, so it also works in a jail without programs.
//! It must be forked before the guest runs.

#[cfg_attr(target_os = "macos", path = "process/macos.rs")]
#[cfg_attr(not(target_os = "macos"), path = "process/linux.rs")]
mod system;

use std::fs::File;
use std::net::{SocketAddr, ToSocketAddrs};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;
use std::{env, io, iter};

use kiln_confinement::forget_unneeded_variables;
use log::LevelFilter;
use nix::sys::signal::SigSet;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{RecvFlags, recv};
use rustix::process::{chdir, setsid};
use rustix::stdio::{dup2_stderr, dup2_stdin, dup2_stdout};

use crate::connection::Address;
use crate::delivery::{Destination, LineFile};
use crate::endpoint::Endpoint;
use crate::export_loop::{Received, SpanSource, export_all};
use crate::settings::{ExporterSettings, LogOutput, headers_from_environment};

/// The wait before the name of the collector is resolved again. Each further wait is twice as long.
const FIRST_WAIT: Duration = Duration::from_millis(500);

/// The maximum wait before the name of the collector is resolved again.
const MAX_WAIT: Duration = Duration::from_mins(1);

/// Starts the exporter, and turns the recording of spans on in this process.
///
/// The exporter exits after the export of the last spans, when this process and all children of its
/// VM have ended.
///
/// # Errors
///
/// Fails if the file for the spans cannot be opened, or if the host refuses to fork.
///
/// # Safety
///
/// This process must not have other threads. The exporter is a fork, in which a lock that another
/// thread holds would never be released.
pub unsafe fn start(settings: &ExporterSettings, log_output: LogOutput) -> io::Result<()> {
    let file = match &settings.endpoint {
        Endpoint::File(path) => Some(open(path)?),
        Endpoint::Http { .. } | Endpoint::Socket(_) => None,
    };
    let (sender, receiver) = system::connect()?;
    let mut kept: Vec<_> = receiver.files().map(AsRawFd::as_raw_fd).collect();
    kept.extend(file.as_ref().map(AsRawFd::as_raw_fd));
    let main = || match export(settings, receiver, file, log_output) {
        Ok(()) => 0,
        Err(error) => {
            log::error!("the trace exporter has failed: {error}");
            1
        }
    };
    // SAFETY: the child uses only the descriptors in `kept`. The caller guarantees that this
    // process has no other threads, so none can hold a lock.
    unsafe { kiln_fork::fork(&kept, main) }?;
    kiln_trace::record_to(sender.socket, sender.presence);
    Ok(())
}

/// Opens the file for the spans, which only its owner can read.
fn open(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.append(true).create(true).mode(0o600).open(path)
}

/// Exports all spans, in the new process, which has no other threads.
fn export(
    settings: &ExporterSettings,
    mut source: Side,
    file: Option<File>,
    log_output: LogOutput,
) -> io::Result<()> {
    let headers = headers_from_environment(|name| env::var_os(name)).map_err(io::Error::other)?;
    // SAFETY: this process has only one thread. It reads no variable afterwards, and has copies of
    // the previous ones.
    unsafe { forget_unneeded_variables() };
    detach(&source.socket, log_output)?;
    let mut destination = match (&settings.endpoint, file) {
        (_, Some(file)) => Destination::File(LineFile::new(file)),
        (Endpoint::Http { host, port, .. }, None) => {
            let Some(addresses) = resolve(host, *port, &mut source) else {
                return Ok(());
            };
            Destination::collector(settings, &headers, Address::Tcp(addresses))
        }
        (Endpoint::Socket(path) | Endpoint::File(path), None) => {
            Destination::collector(settings, &headers, Address::Unix(path.clone()))
        }
    };
    system::confine(&settings.endpoint)?;
    let name = settings.endpoint.to_string();
    export_all(&mut source, &mut destination, &settings.resource, &name);
    Ok(())
}

/// Detaches this process from the one that it was forked from.
fn detach(socket: &OwnedFd, log_output: LogOutput) -> io::Result<()> {
    // The last spans follow after a signal that ends the VM. The process ends by itself.
    SigSet::all().thread_block()?;
    setsid()?;
    // The process must not keep a file system of the user busy.
    chdir("/")?;
    system::set_name();
    // Other programs may wait until all copies of these files are closed.
    dup2_stdin(socket)?;
    dup2_stdout(socket)?;
    if log_output == LogOutput::Discarded {
        log::set_max_level(LevelFilter::Off);
        dup2_stderr(socket)?;
    }
    Ok(())
}

/// Resolves the name of the collector, which a confined process cannot do. Tries again until the
/// name is valid, for example because the network is not ready yet. Returns `None` if all senders
/// have closed their ends before.
fn resolve(host: &str, port: u16, source: &mut Side) -> Option<Vec<SocketAddr>> {
    let mut wait = FIRST_WAIT;
    loop {
        let error = match (host, port).to_socket_addrs() {
            Ok(addresses) => return Some(addresses.collect()),
            Err(error) => error,
        };
        log::warn!("cannot resolve the name of the trace collector `{host}`: {error}");
        if source.wait_for_end(wait) {
            return None;
        }
        wait = (wait * 2).min(MAX_WAIT);
    }
}

/// One side of the connection between the senders and the exporter.
#[derive(Debug)]
struct Side {
    /// The socket for the packets, in non-blocking mode.
    socket: OwnedFd,
    /// One end of a pipe without content, on systems whose sockets do not report that all senders
    /// have closed their ends.
    presence: Option<OwnedFd>,
}

impl Side {
    /// Returns the files.
    fn files(&self) -> impl Iterator<Item = &OwnedFd> {
        iter::once(&self.socket).chain(&self.presence)
    }

    /// Waits for an event of the socket or for the end of the other side, at most for `timeout`.
    /// Returns what has occurred. The end is `HUP`.
    fn wait(&self, event: PollFlags, timeout: Option<Duration>) -> PollFlags {
        // A timeout that is too long for the system is equivalent to none.
        let timeout = timeout.and_then(|timeout| Timespec::try_from(timeout).ok());
        let mut files = vec![PollFd::new(&self.socket, event)];
        // macOS ignores a file without a requested event, although each file reports its end.
        let presence = self.presence.iter();
        files.extend(presence.map(|file| PollFd::new(file, PollFlags::HUP)));
        match poll(&mut files, timeout.as_ref()) {
            Ok(_) => files.iter().map(PollFd::revents).collect(),
            Err(_) => PollFlags::empty(),
        }
    }
}

impl SpanSource for Side {
    fn receive(&mut self, packet: &mut [u8], timeout: Option<Duration>) -> Received {
        let mut have_senders_ended = false;
        loop {
            match recv(&self.socket, &mut *packet, RecvFlags::empty()) {
                // No sender sends an empty packet.
                Ok((0, _)) => return Received::End,
                Ok((count, _)) => return Received::Packet(count),
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) if have_senders_ended => return Received::End,
                Err(Errno::AGAIN) => {
                    let events = self.wait(PollFlags::IN, timeout);
                    if events.is_empty() && timeout.is_some() {
                        return Received::Nothing;
                    }
                    // The last packet can have arrived since the attempt above.
                    have_senders_ended = events.contains(PollFlags::HUP);
                }
                Err(_) => return Received::End,
            }
        }
    }

    fn wait_for_end(&mut self, timeout: Duration) -> bool {
        self.wait(PollFlags::empty(), Some(timeout))
            .contains(PollFlags::HUP)
    }
}

#[cfg(test)]
mod tests;
