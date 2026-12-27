//! Available metrics.

use std::error::Error;

use clap::ValueEnum;

use crate::control::NetworkServer;
use crate::guest::Launcher;
use crate::series::Series;
use crate::vmm::Vmm;
use crate::{
    api_latency, block, boot, clone_density, density, fleet, fork_request, jailed_restore,
    launch_rate, live_fork, migration, network, overhead, restored_density, share, snapshot,
    snapshot_pause, startup,
};

/// A metric of the benchmark.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum Metric {
    /// Time from the start of the VMM to the guest's init.
    ColdBoot,
    /// Time from the `exec` of the VMM to the first instruction of the guest.
    Startup,
    /// Memory of the VMM without that of its idle guest.
    Overhead,
    /// Number of idle guests in a fixed amount of memory.
    Density,
    /// Number of guests that start per second.
    LaunchRate,
    /// Throughput and latency of the network.
    Network,
    /// Like `Network`, with vhost-net for Kiln.
    NetworkVhost,
    /// Operations per second and throughput of a disk.
    Block,
    /// Operations per second and throughput of a file in a shared directory.
    Share,
    /// Latency of the calls to create, boot, pause and resume a guest.
    Api,
    /// Snapshot and restore of a guest with 512 MiB of memory.
    Snapshot,
    /// Pause of a guest during a snapshot.
    SnapshotPause,
    /// Incremental snapshot of an idle guest.
    IncrementalSnapshot,
    /// Memory of each guest of several that were restored from one snapshot.
    RestoredDensity,
    /// Host memory of 50 clones of an idle guest with 1 GiB, restored from a snapshot and, with
    /// Kiln, forked from a running VM. Thirty runs start 6,000 VMs, so this metric is not measured
    /// by default.
    CloneDensity,
    /// Start of 1,000 guests from one snapshot, 100 at a time. It needs a large host, so this metric
    /// is not measured by default.
    Fleet,
    /// Restores of up to 500 guests at once in jails with a network. It needs a large host, so this
    /// metric is not measured by default.
    JailedRestore,
    /// Like `Snapshot`, with 4 GiB of memory. Thirty runs write 250 GB for two VMMs, so this metric
    /// is not measured by default.
    LargeSnapshot,
    /// Live migration between two processes on this host.
    Migration,
    /// Forks of a running guest, and the memory of a child.
    LiveFork,
    /// Fork by an API request, and resume of a child that was forked in advance.
    ForkRequest,
}

impl Metric {
    /// The metrics that are measured by default, in order.
    pub(crate) const DEFAULT: [Self; 17] = [
        Self::ColdBoot,
        Self::Startup,
        Self::Overhead,
        Self::Density,
        Self::LaunchRate,
        Self::Network,
        Self::NetworkVhost,
        Self::Block,
        Self::Share,
        Self::Api,
        Self::Snapshot,
        Self::SnapshotPause,
        Self::IncrementalSnapshot,
        Self::RestoredDensity,
        Self::Migration,
        Self::LiveFork,
        Self::ForkRequest,
    ];

    /// Returns the name on the command line.
    pub(crate) fn name(self) -> String {
        let value = self.to_possible_value();
        value.map_or_else(String::new, |value| value.get_name().to_owned())
    }

    /// Returns whether a VMM supports the feature of this metric.
    pub(crate) fn applies_to(self, vmm: Vmm) -> bool {
        match self {
            // There is no release of `virtiofsd` for aarch64.
            Self::Share if cfg!(target_arch = "aarch64") => vmm == Vmm::Kiln,
            Self::Share | Self::Migration => vmm != Vmm::Firecracker,
            Self::IncrementalSnapshot => vmm != Vmm::CloudHypervisor,
            Self::LiveFork | Self::ForkRequest => vmm.can_fork(),
            Self::JailedRestore => vmm == Vmm::Kiln,
            _ => true,
        }
    }

    /// Returns the minimum number of CPUs for the VMMs. With fewer CPUs, a metric with hundreds of
    /// simultaneous starts measures the shortage of CPU time instead of the VMMs.
    pub(crate) fn minimum_vmm_cpus(self) -> usize {
        match self {
            Self::Fleet | Self::JailedRestore => 16,
            _ => 1,
        }
    }

    /// Measures the metric for every VMM.
    pub(crate) fn measure(
        self,
        launcher: &Launcher,
        vmms: &[Vmm],
        runs: u32,
    ) -> Result<Vec<Series>, Box<dyn Error>> {
        Ok(match self {
            Self::ColdBoot => boot::measure(launcher, vmms, runs)?,
            Self::Startup => startup::measure(launcher, vmms, runs)?,
            Self::Overhead => overhead::measure(launcher, vmms, runs)?,
            Self::Density => density::measure(launcher, vmms, runs)?,
            Self::LaunchRate => launch_rate::measure(launcher, vmms, runs)?,
            Self::Network => network::measure(launcher, vmms, runs, NetworkServer::Vmm)?,
            Self::NetworkVhost => {
                network::measure(launcher, vmms, runs, NetworkServer::HostKernel)?
            }
            Self::Block => block::measure(launcher, vmms, runs)?,
            Self::Share => share::measure(launcher, vmms, runs)?,
            Self::Api => api_latency::measure(launcher, vmms, runs)?,
            Self::Snapshot => snapshot::measure(
                launcher,
                vmms,
                runs,
                512,
                [
                    "API: snapshot, 512 MiB",
                    "Snapshot create, 512 MiB",
                    "Restore to running, 512 MiB",
                    "Restore to answering on vsock, 512 MiB",
                    "VMM start to restored guest answering, 512 MiB",
                ],
            )?,
            Self::SnapshotPause => snapshot_pause::measure(launcher, vmms, runs)?,
            Self::IncrementalSnapshot => snapshot::measure_incremental(launcher, vmms, runs)?,
            Self::RestoredDensity => restored_density::measure(launcher, vmms, runs)?,
            Self::CloneDensity => clone_density::measure(launcher, vmms, runs)?,
            Self::Fleet => fleet::measure(launcher, vmms, runs)?,
            Self::JailedRestore => jailed_restore::measure(launcher, vmms, runs)?,
            Self::Migration => migration::measure(launcher, vmms, runs)?,
            Self::LiveFork => live_fork::measure(launcher, vmms, runs)?,
            Self::ForkRequest => fork_request::measure(launcher, vmms, runs)?,
            Self::LargeSnapshot => snapshot::measure(
                launcher,
                vmms,
                runs,
                4096,
                [
                    "API: snapshot, 4 GiB",
                    "Snapshot create, 4 GiB",
                    "Restore to running, 4 GiB",
                    "Restore to answering on vsock, 4 GiB",
                    "VMM start to restored guest answering, 4 GiB",
                ],
            )?,
        })
    }
}
