//! The activation of additional vCPUs.
//!
//! Linux leaves a vCPU that is added to a running guest offline, and a program must bring it
//! online. The agent does this at its start, and whenever the kernel reports an additional vCPU. A
//! guest whose kernel command line limits the number of CPUs with `maxcpus` keeps this limit at the
//! start of the agent.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::{fs, thread};

use rustix::fd::OwnedFd;
use rustix::io::Errno;
use rustix::net::netlink::{KOBJECT_UEVENT, SocketAddrNetlink};
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, recv, socket_with};

/// The directory of all CPUs.
const CPUS: &str = "/sys/devices/system/cpu";

/// The start of an event for an additional CPU, before its name.
const ADDED: &[u8] = b"add@/devices/system/cpu/";

/// The multicast group for the events of the kernel. No unprivileged program can send to it.
const KERNEL_EVENTS: u32 = 1;

/// The maximum size of an event in Linux.
const EVENT_SIZE: usize = 2048;

/// Starts a thread that brings vCPUs online.
pub(crate) fn start_activation() {
    let started = thread::Builder::new().name("vcpus".to_owned()).spawn(|| {
        let result = events_of_kernel().and_then(|events| {
            // The socket receives the events from now on, so no vCPU is missed.
            if !has_limit(&fs::read_to_string("/proc/cmdline")?) {
                activate_all()?;
            }
            activate_added(&events)
        });
        // A guest without `/sys` cannot bring vCPUs online.
        if let Err(error) = result
            && error.kind() != ErrorKind::NotFound
        {
            eprintln!("kiln-agent: cannot bring additional vCPUs online: {error}");
        }
    });
    if let Err(error) = started {
        eprintln!("kiln-agent: cannot start a thread for additional vCPUs: {error}");
    }
}

/// Returns a socket that receives the device events of the kernel.
fn events_of_kernel() -> io::Result<OwnedFd> {
    let socket = socket_with(
        AddressFamily::NETLINK,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        Some(KOBJECT_UEVENT),
    )?;
    bind(&socket, &SocketAddrNetlink::new(0, KERNEL_EVENTS))?;
    Ok(socket)
}

/// Brings each additional vCPU online. Returns only after an error.
fn activate_added(events: &OwnedFd) -> io::Result<()> {
    let mut event = [0; EVENT_SIZE];
    loop {
        match recv(events, &mut event, RecvFlags::empty()) {
            Ok((_, size)) => {
                let event = event.get(..size).unwrap_or_default();
                if let Some(cpu) = added_cpu(event) {
                    activate(&cpu);
                }
            }
            Err(Errno::INTR) => {}
            // The kernel has dropped events, because the agent was too slow.
            Err(Errno::NOBUFS) => activate_all()?,
            Err(error) => return Err(error.into()),
        }
    }
}

/// Returns the directory of the CPU that an event adds.
fn added_cpu(event: &[u8]) -> Option<PathBuf> {
    let name = event.strip_prefix(ADDED)?.split(|byte| *byte == 0).next()?;
    let name = str::from_utf8(name).ok()?;
    is_cpu(name).then(|| Path::new(CPUS).join(name))
}

/// Returns whether a name in the directory of all CPUs belongs to a CPU, such as `cpu3`.
fn is_cpu(name: &str) -> bool {
    let number = name.strip_prefix("cpu").unwrap_or_default();
    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// Brings all vCPUs online.
fn activate_all() -> io::Result<()> {
    for entry in fs::read_dir(CPUS)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(is_cpu) {
            activate(&entry.path());
        }
    }
    Ok(())
}

/// Brings a vCPU online. Has no effect if it already is.
fn activate(cpu: &Path) {
    let file = cpu.join("online");
    // Not every CPU has this file: Linux does not permit the first one to go offline.
    if !fs::read(&file).is_ok_and(|state| state.starts_with(b"0")) {
        return;
    }
    if let Err(error) = fs::write(&file, "1")
        // The VMM can remove the vCPU at any time.
        && error.kind() != ErrorKind::NotFound
    {
        let name = cpu.file_name().unwrap_or(OsStr::new("a vCPU"));
        eprintln!(
            "kiln-agent: cannot bring {} online: {error}",
            name.display()
        );
    }
}

/// Returns whether a kernel command line limits the number of CPUs at boot.
fn has_limit(command_line: &str) -> bool {
    let mut parameters = command_line.split_ascii_whitespace();
    parameters.any(|parameter| parameter.starts_with("maxcpus=") || parameter == "nosmp")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_additional_cpu_is_activated() {
        let cpu = |event: &str| added_cpu(event.as_bytes());
        let added = "add@/devices/system/cpu/cpu12\0ACTION=add\0SUBSYSTEM=cpu\0";
        assert_eq!(cpu(added), Some(Path::new(CPUS).join("cpu12")));
        for event in [
            "remove@/devices/system/cpu/cpu12\0",
            "add@/devices/system/cpu/cpu\0",
            "add@/devices/system/cpu/cpufreq\0",
            "add@/devices/system/cpu/cpu1/cache\0",
            "add@/devices/system/cpu/../cpu1\0",
            "add@/devices/system/node/node0\0",
            "",
        ] {
            assert_eq!(cpu(event), None, "{event}");
        }
    }

    #[test]
    fn a_limit_in_the_command_line_is_respected() {
        assert!(has_limit("console=ttyS0 maxcpus=2 ro"));
        assert!(!has_limit("console=ttyS0 nr_cpus=8 ro"));
    }
}
