//! Init program of the guest used by tests and benchmarks.
//!
//! All VMMs boot the same guest, so the program does not depend on a specific VMM. As the init
//! process, it writes the boot marker to the console before any other work, and then serves
//! commands over vsock. With the argument `latency`, it measures network round trips instead.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod commands;
#[cfg(target_os = "linux")]
mod init;
mod latency;

use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["latency", "serve", address] => report(latency::serve(address)),
        ["latency", "measure", address, seconds] => report(measure(address, seconds)),
        #[cfg(target_os = "linux")]
        _ if std::process::id() == 1 => init::run(),
        _ => {
            eprintln!(
                "usage: kiln-test-guest latency serve ADDRESS\n       \
                 kiln-test-guest latency measure ADDRESS SECONDS"
            );
            ExitCode::from(2)
        }
    }
}

/// Measures round trips to a server and prints them as one line of JSON.
fn measure(address: &str, seconds: &str) -> Result<(), latency::LatencyError> {
    let duration = latency::parse_duration(seconds)?;
    println!("{}", latency::measure(address, duration)?.to_json());
    Ok(())
}

/// Turns a result into an exit code, printing an error if there is one.
fn report(result: Result<(), latency::LatencyError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
