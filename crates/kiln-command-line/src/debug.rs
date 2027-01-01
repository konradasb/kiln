//! `kiln debug`: a connection between a debugger and the kernel of a guest.

use std::io::{self, IsTerminal, Read, Write};
use std::net::Shutdown;

use clap::Args;
use kiln_unix_socket::BlockingReader;

use crate::Error;
use crate::diagnostics::tell;
use crate::failure::{Failure, host_failure};
use crate::named_vm::NamedVm;
use crate::session_threads::start_thread;

/// The size of a single read in bytes.
const PIECE_SIZE: usize = 16 << 10;

/// The arguments of `kiln debug`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln debug web

The command speaks the remote protocol of GDB on standard input and output, so GDB starts it itself:

  gdb vmlinux -ex 'target remote | kiln debug web'

The VM pauses until the debugger continues it. After `detach`, `quit` or the end of this command, it
runs as before.

docs/debugging.md describes the preparation of the kernel, and how to debug a boot from its first
instruction.")]
pub(crate) struct Debug {
    /// Name of the VM, a unique prefix of it, its URL, or the path of its API socket.
    #[arg(value_name = "VM")]
    name: String,
}

impl Debug {
    /// Transfers data between the debugger and the VM until one side ends.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        if io::stdin().is_terminal() {
            tell(format_args!(
                "a debugger must start this command: gdb vmlinux -ex 'target remote | kiln debug {}'",
                self.name
            ));
        }
        let connection = vm.client().debugger()?;
        let commands = connection.try_clone();
        let commands =
            commands.map_err(|error| host_failure("to duplicate a file descriptor", &error))?;
        // The VM can end the session first, so this process does not wait for the thread.
        start_thread("input", move || {
            // An error of either side ends the session like the end of the input.
            let _ = io::copy(&mut io::stdin(), &mut &commands);
            let _ = commands.shutdown(Shutdown::Write);
        })?;
        let mut connection = BlockingReader(&connection);
        let mut piece = [0; PIECE_SIZE];
        loop {
            let size = match connection.read(&mut piece) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result.map_err(interrupted)?,
            };
            let received = piece.get(..size).unwrap_or_default();
            if received.is_empty() {
                return Ok(());
            }
            output.write_all(received)?;
            output.flush()?;
        }
    }
}

/// Returns the failure for a connection that ended early.
fn interrupted(error: io::Error) -> Failure {
    kiln_sdk::Error::Interrupted(error).into()
}
