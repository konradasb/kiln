//! Memory server for the file `memory` of a snapshot, for benchmarks of restores. Usage:
//! `serve_memory_file SOCKET FILE`. The server handles one VM at a time.
//!
//! The server can be restarted with the same file while a VM loads its memory. Remove the socket of
//! the previous server first.
#![cfg_attr(
    target_os = "linux",
    expect(clippy::print_stderr, reason = "the example is a command-line program")
)]

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use std::env::args_os;
    use std::fs::File;
    use std::io::ErrorKind;
    use std::path::Path;

    use kiln_memory_protocol::MemoryServer;

    let arguments: Vec<_> = args_os().skip(1).collect();
    let [socket, memory] = arguments.as_slice() else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let memory = File::open(memory)?;
    let server = MemoryServer::listen(Path::new(socket))?;
    loop {
        // The error of one VM does not stop the server.
        if let Err(error) = server.accept()?.serve(&memory) {
            eprintln!("the connection to a VM failed: {error}");
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
