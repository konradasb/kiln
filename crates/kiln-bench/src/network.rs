//! Throughput and latency of the network between a guest and its host.
//!
//! The packets only pass a tap device, so no physical network limits the result. The host side runs
//! on the CPU of the harness, away from the VMMs.

use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use thiserror::Error;

use crate::control::{Attachments, ControlError, ControlledVmm, NetworkServer};
use crate::guest::Launcher;
use crate::network_namespace::{NetworkError, NetworkNamespace, TAP};
use crate::quantity::Quantity;
use crate::scoped_process::ScopedProcess;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::series::Series;
use crate::vmm::{GuestSize, Vmm};

/// Configures the network of the guest. `network_namespace` configures the address of the host.
const CONFIGURE: &str = "ip address add 10.200.0.2/30 dev eth0 && ip link set eth0 up";

/// Sends from the guest to the host for two seconds.
const SEND: &str = "iperf3 --client 10.200.0.1 --time 2 --json";

/// Sends from the host to the guest for two seconds. The sender does not copy its data. It has a
/// single CPU, and would otherwise be slower than some of the VMMs.
const RECEIVE: &str = "iperf3 --client 10.200.0.1 --time 2 --json --reverse --zerocopy";

/// Exchanges single bytes with the host for one second.
const LATENCY: &str = "kiln-test-guest latency measure 10.200.0.1:7000 1";

/// The address of the server for the latency test.
const LATENCY_SERVER: &str = "10.200.0.1:7000";

/// The time limit of a test.
const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum GuestNetworkError {
    /// The VMM or its guest failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The directory for the sockets could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The network of the host could not be created.
    #[error(transparent)]
    Network(#[from] NetworkError),
    /// A server for the guest could not be started.
    #[error("cannot start {}: {source}", program.display())]
    Server {
        /// The server.
        program: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// A test reported no result.
    #[error("a network test reported no result with {}: {output}", vmm.name())]
    NoResult {
        /// The VMM.
        vmm: Vmm,
        /// The output of the test.
        output: String,
    },
}

/// Measures the network of a guest of every VMM. With [`NetworkServer::HostKernel`], Kiln uses
/// vhost-net.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
    network_server: NetworkServer,
) -> Result<Vec<Series>, GuestNetworkError> {
    let [send, receive, latency] = match network_server {
        NetworkServer::Vmm => [
            "Network: TCP, guest to host",
            "Network: TCP, host to guest, zero-copy sender",
            "Network: TCP request and response",
        ],
        NetworkServer::HostKernel => [
            "Network with vhost-net: TCP, guest to host",
            "Network with vhost-net: TCP, host to guest, zero-copy sender",
            "Network with vhost-net: TCP request and response",
        ],
    };
    let quantities = [
        Quantity::higher(send, "Gbit/s"),
        Quantity::higher(receive, "Gbit/s"),
        Quantity::microseconds(latency),
    ];
    // The namespace is declared before the processes in it, so that it is dropped last.
    let namespace = NetworkNamespace::create()?;
    let _throughput = serve(launcher, &namespace, "iperf3".into(), &["--server"])?;
    let _latency = serve(
        launcher,
        &namespace,
        launcher.artifacts().test_guest(),
        &["latency", "serve", LATENCY_SERVER],
    )?;
    let series = Series::interleaved(quantities, vmms, runs, |vmm| {
        let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
        let controlled = ControlledVmm::start_in(launcher, vmm, scratch.path(), &namespace)?;
        controlled.create(
            GuestSize::DEFAULT,
            Attachments {
                tap: Some(TAP),
                network_server,
                ..Attachments::default()
            },
        )?;
        controlled.boot()?;
        controlled.wait_for_guest()?;
        controlled.run_in_guest(CONFIGURE, TEST_TIMEOUT)?;
        let test = |command, result: fn(&Value) -> Option<f64>| {
            let output = controlled.run_in_guest(command, TEST_TIMEOUT)?;
            serde_json::from_str(&output)
                .ok()
                .and_then(|report| result(&report))
                .ok_or(GuestNetworkError::NoResult { vmm, output })
        };
        Ok::<_, GuestNetworkError>([
            test(SEND, gigabits_per_second)?,
            test(RECEIVE, gigabits_per_second)?,
            test(LATENCY, median_microseconds)?,
        ])
    })?;
    Ok(series.into())
}

/// Starts a server in the namespace.
fn serve(
    launcher: &Launcher,
    namespace: &NetworkNamespace,
    program: PathBuf,
    arguments: &[&str],
) -> Result<ScopedProcess, GuestNetworkError> {
    let mut command = namespace.command(&program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    launcher
        .start_beside(&mut command)
        .map_err(|source| GuestNetworkError::Server { program, source })
}

/// Returns the throughput at the receiver from an iperf3 report.
fn gigabits_per_second(report: &Value) -> Option<f64> {
    let bits = report
        .pointer("/end/sum_received/bits_per_second")?
        .as_f64()?;
    (bits > 0.0).then_some(bits / 1e9)
}

/// Returns the median round-trip time from a report of the latency test.
fn median_microseconds(report: &Value) -> Option<f64> {
    Some(report.get("p50_ns")?.as_f64()? / 1000.0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn throughput_is_measured_at_the_receiver() {
        let report = json!({ "end": {
            "sum_sent": { "bits_per_second": 9e9 },
            "sum_received": { "bits_per_second": 8e9 },
        }});
        assert_eq!(gigabits_per_second(&report), Some(8.0));
        assert_eq!(gigabits_per_second(&json!({ "error": "refused" })), None);
    }

    #[test]
    fn latency_is_the_median() {
        assert_eq!(
            median_microseconds(&json!({ "p50_ns": 81_500, "p99_ns": 1 })),
            Some(81.5)
        );
    }
}
