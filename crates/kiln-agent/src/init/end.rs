//! The end of the guest.

use std::fs;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use kiln_agent_protocol::FIRST_EXIT_PORT;
use rustix::fs::sync;
use rustix::io::Errno;
use rustix::mount::{MountFlags, UnmountFlags, mount_remount, unmount};
use rustix::process::{Pid, Signal, WaitOptions, getpid, kill_process, wait};
use rustix::system::{RebootCommand, reboot};
use rustix::termios::tcdrain;
use vsock::{VMADDR_CID_HOST, VsockAddr, VsockStream};

/// The time for all processes to end after `SIGKILL`. A process that waits for a device can take
/// longer.
const KILL_TIMEOUT: Duration = Duration::from_secs(5);

/// The interval between two attempts to kill the remaining processes.
const INTERVAL: Duration = Duration::from_millis(1);

/// Ends all processes, unmounts the disks, reports the exit code of the program, and powers the
/// guest off.
///
/// Like a container runtime, this function kills the remaining processes without a warning. Only
/// the program itself receives a signal to end in an orderly way.
pub(super) fn power_off(exit_code: Option<u8>) -> ! {
    kill_all();
    unmount_all();
    if let Some(exit_code) = exit_code {
        report(exit_code);
    }
    // The kernel reports the end of the machine on the console, which contains only the output of
    // the program. Without this setting, the log has an additional line.
    let _ = fs::write("/proc/sys/kernel/printk", "0");
    // The console may still transfer output.
    let _ = tcdrain(io::stdout());
    let result = reboot(RebootCommand::PowerOff);
    // The kernel panics when the init process exits, so the host learns that the guest has failed.
    eprintln!("kiln-agent: cannot power the guest off: {result:?}");
    std::process::exit(1)
}

/// Kills all other processes, and waits for their end.
fn kill_all() {
    let started = Instant::now();
    while started.elapsed() < KILL_TIMEOUT {
        for process in processes() {
            // The process may have ended in the meantime. Threads of the kernel ignore the signal.
            let _ = kill_process(process, Signal::KILL);
        }
        // A process whose parent has ended becomes a child of this process. Without children, no
        // other process is left.
        loop {
            match wait(WaitOptions::NOHANG) {
                Ok(Some(_)) | Err(Errno::INTR) => {}
                Ok(None) => break,
                Err(_) => return,
            }
        }
        thread::sleep(INTERVAL);
    }
}

/// Returns the IDs of all other processes.
fn processes() -> impl Iterator<Item = Pid> {
    let entries = fs::read_dir("/proc").into_iter().flatten().flatten();
    let numbers = entries.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    numbers
        .filter_map(Pid::from_raw)
        .filter(|process| *process != getpid())
}

/// Unmounts all filesystems, so that the disks are consistent and need no recovery. The root
/// filesystem becomes read-only instead.
fn unmount_all() {
    sync();
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    for mount in mounts.lines().rev() {
        let mut fields = mount.split(' ');
        let (source, target) = (fields.next(), fields.next());
        if let (Some(source), Some(target)) = (source, target)
            && source.starts_with("/dev/")
            && target != "/"
        {
            // The filesystem is already synchronized if this fails.
            let _ = unmount(target, UnmountFlags::empty());
        }
    }
    let _ = mount_remount("/", MountFlags::RDONLY, c"");
}

/// Reports the exit code to the host. See [`FIRST_EXIT_PORT`].
fn report(exit_code: u8) {
    let port = FIRST_EXIT_PORT.saturating_add(exit_code.into());
    // The host always refuses the connection, after it has recorded the port.
    let _ = VsockStream::connect(&VsockAddr::new(VMADDR_CID_HOST, port));
}
