//! The end of the guest.

use std::fs;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use kiln_agent_protocol::FIRST_EXIT_PORT;
use rustix::fs::sync;
use rustix::io::Errno;
use rustix::mount::{MountFlags, UnmountFlags, mount_remount, unmount};
use rustix::process::{Pid, Signal, WaitOptions, kill_process_group, wait};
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
        // For the init process, this is every process except itself. The kernel signals all of them
        // at once, so none escapes by a fork. Its own threads ignore the signal.
        let _ = kill_process_group(Pid::INIT, Signal::KILL);
        // A process whose parent has ended becomes a child of this process. Without children, no
        // other process is left.
        while started.elapsed() < KILL_TIMEOUT {
            match wait(WaitOptions::NOHANG) {
                Ok(Some(_)) | Err(Errno::INTR) => {}
                Ok(None) => break,
                Err(_) => return,
            }
        }
        thread::sleep(INTERVAL);
    }
}

/// Unmounts all filesystems, so that the disks are consistent and need no recovery. The root
/// filesystem becomes read-only instead.
fn unmount_all() {
    sync();
    let mounts = fs::read("/proc/self/mounts").unwrap_or_default();
    for target in mounts.rsplit(|byte| *byte == b'\n').filter_map(disk_target) {
        // The filesystem is already synchronized if this fails.
        let _ = unmount(target, UnmountFlags::empty());
    }
    let _ = mount_remount("/", MountFlags::RDONLY, c"");
}

/// Returns the mount point in a line of `/proc/self/mounts`, if a disk other than the root disk is
/// mounted there. A path can contain any bytes.
fn disk_target(line: &[u8]) -> Option<Vec<u8>> {
    let mut fields = line.split(|byte| *byte == b' ');
    let (source, target) = (fields.next()?, fields.next()?);
    (source.starts_with(b"/dev/") && target != b"/").then(|| unescaped(target))
}

/// Returns the original of a path in which the kernel has replaced spaces, line feeds and
/// backslashes by a backslash and three octal digits.
fn unescaped(mut path: &[u8]) -> Vec<u8> {
    let mut original = Vec::with_capacity(path.len());
    while let Some((first, rest)) = path.split_first() {
        let escaped = rest.split_at_checked(3).filter(|_| *first == b'\\');
        let decoded = escaped.and_then(|(digits, rest)| {
            let digits = str::from_utf8(digits).ok()?;
            Some((u8::from_str_radix(digits, 8).ok()?, rest))
        });
        let (byte, rest) = decoded.unwrap_or((*first, rest));
        original.push(byte);
        path = rest;
    }
    original
}

/// Reports the exit code to the host. See [`FIRST_EXIT_PORT`].
fn report(exit_code: u8) {
    let port = FIRST_EXIT_PORT.saturating_add(exit_code.into());
    // The host always refuses the connection, after it has recorded the port.
    let _ = VsockStream::connect(&VsockAddr::new(VMADDR_CID_HOST, port));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mount_points_of_disks_can_contain_any_bytes() {
        let target = |line: &[u8]| disk_target(line);
        assert_eq!(target(b"/dev/vda / ext4 rw 0 0"), None);
        assert_eq!(target(b"proc /proc proc rw 0 0"), None);
        assert_eq!(target(b""), None);
        assert_eq!(target(b"/dev/vdb /data ext4 rw 0 0").unwrap(), b"/data");
        let escaped = b"/dev/vdc /my\\040data\\134040\\012\xff ext4 rw 0 0";
        assert_eq!(target(escaped).unwrap(), b"/my data\\040\n\xff");
        // The kernel writes no such path.
        assert_eq!(target(b"/dev/vdd /a\\9 ext4 rw 0 0").unwrap(), b"/a\\9");
    }
}
