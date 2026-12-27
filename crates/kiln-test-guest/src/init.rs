//! The init process of the guest.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::thread;

use rustix::mount::{MountFlags, mount};
use vsock::{VMADDR_CID_ANY, VsockListener};

use crate::commands;

/// The line that marks the end of the boot. The benchmark harness measures the time until it
/// appears on the serial console.
const BOOT_MARKER: &str = "KILN-GUEST-BOOTED";

/// The vsock port for commands.
const COMMAND_PORT: u32 = 1024;

/// The file systems to mount: type and mount point.
const FILE_SYSTEMS: &[(&str, &str)] = &[
    ("proc", "/proc"),
    ("sysfs", "/sys"),
    ("tmpfs", "/tmp"),
    ("tmpfs", "/run"),
];

/// Writes the boot marker, and then serves commands. Never returns, because the kernel panics if
/// the init process exits.
pub(crate) fn run() -> ExitCode {
    // The marker comes first, so that the boot time does not include the work of this program.
    write_console(BOOT_MARKER);
    mount_file_systems();
    if Path::new("/dev/vsock").exists() {
        serve_commands();
    }
    loop {
        thread::park();
    }
}

/// Writes a line to the console, if the guest has one.
fn write_console(line: &str) {
    let mut console = io::stdout();
    // The guest also works without a console.
    let _ = writeln!(console, "{line}").and_then(|()| console.flush());
}

/// Mounts the virtual and the writable file systems. The kernel has already mounted `/dev`.
fn mount_file_systems() {
    let flags = MountFlags::NOSUID | MountFlags::NODEV;
    for (kind, target) in FILE_SYSTEMS {
        if let Err(error) = mount(*kind, *target, *kind, flags, None) {
            write_console(&format!("cannot mount {target}: {error}"));
        }
    }
    if let Err(error) = fs::create_dir_all("/run/netns") {
        write_console(&format!("cannot create /run/netns: {error}"));
    }
}

/// Serves commands over vsock, with one thread per connection.
fn serve_commands() {
    let listener = match VsockListener::bind_with_cid_port(VMADDR_CID_ANY, COMMAND_PORT) {
        Ok(listener) => listener,
        Err(error) => {
            write_console(&format!(
                "cannot listen on vsock port {COMMAND_PORT}: {error}"
            ));
            return;
        }
    };
    for connection in listener.incoming() {
        match connection {
            Ok(stream) => {
                thread::spawn(move || {
                    if let Err(error) = commands::serve(&stream, &stream) {
                        write_console(&format!("command connection ended: {error}"));
                    }
                });
            }
            Err(error) => write_console(&format!("cannot accept on vsock: {error}")),
        }
    }
}
