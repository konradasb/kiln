//! Guest agent for command execution, file copies and connections to servers.
//!
//! The guest starts the agent as a service. The agent accepts vsock connections only from the host,
//! and executes the requests as root. `docs/decisions/0074-the-guest-agent.md` describes the access
//! control. The agent also brings additional vCPUs online, and on aarch64, corrects the wall clock
//! after a long pause. The rest of Kiln works without the agent.
//!
//! In a guest from a container image, the agent is the init process, and also runs the program of
//! the image.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod accounts;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
mod clock;
#[cfg(target_os = "linux")]
mod command;
#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod init;
#[cfg(target_os = "linux")]
mod open_files;
#[cfg(target_os = "linux")]
mod processors;
#[cfg(target_os = "linux")]
mod server;
#[cfg(target_os = "linux")]
mod service;
#[cfg(target_os = "linux")]
mod tunnel;

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    // The kernel passes unknown parameters of its command line as arguments, so they have no
    // meaning here.
    if init::is_this_process() {
        init::run();
    }
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    let result = match first.as_ref().and_then(|word| word.to_str()) {
        None if first.is_none() => server::run(),
        Some(command::launcher::WORD) => command::launcher::run(arguments),
        Some(init::supervisor::WORD) => return init::supervisor::run(),
        Some("--version") => {
            println!("kiln-agent {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("usage: kiln-agent [--version]\n\nServes requests of the host over vsock.");
            return ExitCode::from(2);
        }
    };
    // Both functions return only after an error.
    eprintln!("kiln-agent: {result}");
    ExitCode::from(command::launcher::NOT_STARTED)
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("kiln-agent supports only Linux guests");
    ExitCode::from(2)
}
