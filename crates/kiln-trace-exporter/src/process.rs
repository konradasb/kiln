//! The process of the exporter.
//!
//! The process is a fork and not a separate program, so it also works in a jail without programs.
//! It must be forked before the guest runs.

use std::fs::File;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use kiln_confinement::{Confinement, ThreadKind};
use log::LevelFilter;
use nix::sys::signal::SigSet;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, recv, socketpair};
use rustix::process::{chdir, setsid};
use rustix::stdio::{dup2_stderr, dup2_stdin, dup2_stdout};
use rustix::thread::{CapabilitySet, CapabilitySets, set_capabilities};

use crate::connection::Address;
use crate::delivery::Destination;
use crate::endpoint::Endpoint;
use crate::export_loop::{Received, SpanSource, export_all};
use crate::settings::ExporterSettings;

/// The wait before the name of the collector is resolved again. Each further wait is twice as long.
const FIRST_WAIT: Duration = Duration::from_millis(500);

/// The maximum wait before the name of the collector is resolved again.
const MAX_WAIT: Duration = Duration::from_mins(1);

/// The destination of the exporter's log messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogOutput {
    /// Standard error of the calling process.
    Inherited,
    /// Nowhere. The exporter also closes standard error, so a program that reads the messages of a
    /// short command does not wait for the exporter.
    Discarded,
}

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
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let (sender, receiver) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None)?;
    let mut kept = vec![receiver.as_raw_fd()];
    kept.extend(file.as_ref().map(AsRawFd::as_raw_fd));
    let main = || {
        let source = Packets(receiver);
        match export(settings, source, file, log_output) {
            Ok(()) => 0,
            Err(error) => {
                log::error!("the trace exporter has failed: {error}");
                1
            }
        }
    };
    // SAFETY: the child uses only the descriptors in `kept`. The caller guarantees that this
    // process has no other threads, so none can hold a lock.
    unsafe { kiln_fork::fork(&kept, main) }?;
    kiln_trace::record_to(sender);
    Ok(())
}

/// Opens the file for the spans, which only its owner can read.
fn open(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.append(true).create(true).mode(0o600).open(path)
}

/// Exports all spans, in the new process.
fn export(
    settings: &ExporterSettings,
    mut source: Packets,
    file: Option<File>,
    log_output: LogOutput,
) -> io::Result<()> {
    detach(&source.0, log_output)?;
    let mut destination = match (&settings.endpoint, file) {
        (_, Some(file)) => Destination::File(file),
        (Endpoint::Http { host, port, .. }, None) => {
            let Some(addresses) = resolve(host, *port, &mut source) else {
                return Ok(());
            };
            Destination::collector(settings, Address::Tcp(addresses))
        }
        (Endpoint::Socket(path) | Endpoint::File(path), None) => {
            Destination::collector(settings, Address::Unix(path.clone()))
        }
    };
    confine(&settings.endpoint)?;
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
    // The name is only for tools such as `ps`.
    let _ = rustix::thread::set_name(c"kiln-trace");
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
fn resolve(host: &str, port: u16, source: &mut Packets) -> Option<Vec<SocketAddr>> {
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

/// Limits this process to connections with the collector.
fn confine(endpoint: &Endpoint) -> io::Result<()> {
    set_capabilities(
        None,
        CapabilitySets {
            effective: CapabilitySet::empty(),
            permitted: CapabilitySet::empty(),
            inheritable: CapabilitySet::empty(),
        },
    )?;
    let mut confinement = Confinement::new(ThreadKind::TraceExporter)?;
    if let Endpoint::Http { port, .. } = endpoint {
        confinement = confinement.allow_connections(*port)?;
    }
    Ok(confinement.apply()?)
}

/// The receiving side of the socket. It is in non-blocking mode.
#[derive(Debug)]
struct Packets(OwnedFd);

impl Packets {
    /// Waits for an event, or for the end of all senders.
    fn wait(&self, event: PollFlags, timeout: Option<Duration>) -> PollFlags {
        // A timeout that is too long for the system is equivalent to none.
        let timeout = timeout.and_then(|timeout| Timespec::try_from(timeout).ok());
        let mut files = [PollFd::new(&self.0, event)];
        match poll(&mut files, timeout.as_ref()) {
            Ok(_) => files[0].revents(),
            Err(_) => PollFlags::empty(),
        }
    }
}

impl SpanSource for Packets {
    fn receive(&mut self, packet: &mut [u8], timeout: Option<Duration>) -> Received {
        loop {
            match recv(&self.0, &mut *packet, RecvFlags::empty()) {
                // No sender sends an empty packet.
                Ok((0, _)) => return Received::End,
                Ok((count, _)) => return Received::Packet(count),
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => {
                    if self.wait(PollFlags::IN, timeout).is_empty() && timeout.is_some() {
                        return Received::Nothing;
                    }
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
