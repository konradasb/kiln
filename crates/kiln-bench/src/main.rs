//! Benchmarks of Kiln, Firecracker and Cloud Hypervisor on one host.
//!
//! Every VMM boots the same kernel and root file system. The runs of the VMMs are interleaved, so
//! that other load on the host affects all of them equally, and the VMMs run on dedicated CPUs.
//! `cargo xtask bench` runs this program on a lab host.
#![forbid(unsafe_code)]

mod affinity;
mod api_latency;
mod block;
mod boot;
mod clone_density;
mod control;
mod density;
mod fio;
mod fleet;
mod fork_children;
mod fork_request;
mod forkable_parent;
mod guest;
mod host;
mod http;
mod jailed_restore;
mod jails;
mod launch_rate;
mod live_fork;
mod memory_file;
mod memory_group;
mod metric;
mod migration;
mod network;
mod network_namespace;
mod open_files;
mod overhead;
mod process_memory;
mod processors;
mod quantity;
mod report;
mod restored_density;
mod scoped_process;
mod scratch;
mod series;
mod share;
mod snapshot;
mod snapshot_clones;
mod snapshot_pause;
mod startup;
mod statistics;
mod trace;
mod vmm;
mod vsock;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::Parser;

use crate::affinity::{CpuList, CpuPlan};
use crate::guest::Launcher;
use crate::metric::Metric;
use crate::processors::{ConstantClock, PROCESSORS};
use crate::report::{MetricResult, Report};
use crate::statistics::MOST_SAMPLES;
use crate::vmm::{Artifacts, Vmm};

/// Benchmark Kiln, Firecracker and Cloud Hypervisor on this host.
#[derive(Debug, Parser)]
#[command(version)]
struct Arguments {
    /// Directory with `vmms/` and `guest/`.
    #[arg(long, default_value = "/var/lib/kiln-lab")]
    lab_directory: PathBuf,
    /// Directory for `results.json` and `report.md`.
    #[arg(long)]
    output: PathBuf,
    /// Number of runs of each VMM for each metric.
    #[arg(long, default_value_t = 30,
          value_parser = clap::value_parser!(u32).range(1..=i64::from(MOST_SAMPLES)))]
    runs: u32,
    /// Metrics to measure. The default is all metrics except the longest ones.
    #[arg(long, value_enum, value_delimiter = ',', default_values_t = Metric::DEFAULT)]
    metrics: Vec<Metric>,
    /// VMMs to run.
    #[arg(long, value_enum, value_delimiter = ',',
          default_values_t = [Vmm::Kiln, Vmm::Firecracker, Vmm::CloudHypervisor])]
    vmms: Vec<Vmm>,
    /// CPUs of the harness, such as `1-8,10`.
    #[arg(long, default_value = "1")]
    harness_cpus: CpuList,
    /// CPUs of the VMMs, such as `2,3`.
    #[arg(long, default_value = "2,3")]
    vmm_cpus: CpuList,
    /// Run all CPUs of the host at a constant clock rate during the benchmarks.
    #[arg(long)]
    constant_clock: bool,
}

fn main() -> ExitCode {
    match run(&Arguments::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the benchmarks and writes the results.
fn run(arguments: &Arguments) -> Result<(), Box<dyn Error>> {
    check_cpu_count(&arguments.metrics, &arguments.vmm_cpus)?;
    let artifacts = Artifacts::in_directory(&arguments.lab_directory);
    let sysfs = Path::new(PROCESSORS);
    let mut cpus = arguments.vmm_cpus.0.clone();
    cpus.extend(&arguments.harness_cpus.0);
    processors::check_topology(sysfs, &cpus)?;
    // The previous settings return at the end of this function.
    let _clock = arguments
        .constant_clock
        .then(|| ConstantClock::start(sysfs))
        .transpose()?;
    let first_cpu = arguments
        .harness_cpus
        .0
        .first()
        .copied()
        .unwrap_or_default();
    let clock = processors::clock_settings(sysfs, first_cpu);
    let host = host::describe(&artifacts, &arguments.vmms, clock)?;
    let cpus = CpuPlan::new(
        arguments.harness_cpus.0.clone(),
        arguments.vmm_cpus.0.clone(),
    );
    let launcher = Launcher::new(artifacts, cpus, arguments.lab_directory.clone());

    let mut report = Report::new(host);
    let mut failed = Vec::new();
    for &metric in &arguments.metrics {
        let started = Instant::now();
        match measure(metric, &launcher, arguments) {
            Ok(results) => report.extend(results),
            // A series takes hours, so the other metrics are still measured.
            Err(error) => {
                eprintln!("error: {}: {error}", metric.name());
                failed.push(metric.name());
            }
        }
        eprintln!("{}: {:.0?}", metric.name(), started.elapsed());
        // The results so far remain available if the series is interrupted.
        report.write(&arguments.output)?;
    }
    print!("{}", report.to_markdown());
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("no results for {}", failed.join(", ")).into())
    }
}

/// Fails if a metric needs more CPUs than the VMMs have.
fn check_cpu_count(metrics: &[Metric], cpus: &CpuList) -> Result<(), String> {
    for metric in metrics {
        let (minimum, selected) = (metric.minimum_vmm_cpus(), cpus.0.len());
        if selected < minimum {
            return Err(format!(
                "the metric {} needs at least {minimum} CPUs for the VMMs, and --vmm-cpus selects \
                 {selected}",
                metric.name()
            ));
        }
    }
    Ok(())
}

/// Measures a metric for the selected VMMs that support it. There are no results if none does.
fn measure(
    metric: Metric,
    launcher: &Launcher,
    arguments: &Arguments,
) -> Result<Vec<MetricResult>, Box<dyn Error>> {
    let mut vmms = arguments.vmms.clone();
    vmms.retain(|vmm| metric.applies_to(*vmm));
    if vmms.is_empty() {
        eprintln!("{}: no selected VMM supports this metric", metric.name());
        return Ok(Vec::new());
    }
    let busy_before = host::wait_until_quiet()?;
    let series = metric.measure(launcher, &vmms, arguments.runs)?;
    let busy_with_other_work = [busy_before, host::busy_fraction()?];
    let results = series.into_iter().map(|series| MetricResult {
        series,
        busy_with_other_work,
    });
    Ok(results.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_of_runs_is_limited() {
        let parse = |runs| Arguments::try_parse_from(["", "--output", "results", "--runs", runs]);
        assert_eq!(parse("1000").unwrap().runs, MOST_SAMPLES);
        for runs in ["0", "1001"] {
            assert!(parse(runs).is_err(), "{runs}");
        }
    }

    #[test]
    fn a_metric_without_a_vmm_has_no_results() {
        let arguments = ["", "--output", "results", "--vmms", "firecracker"];
        let arguments = Arguments::try_parse_from(arguments).unwrap();
        let artifacts = Artifacts::in_directory(Path::new("/nowhere"));
        let cpus = CpuPlan::new(vec![1], vec![2]);
        let launcher = Launcher::new(artifacts, cpus, "/nowhere".into());
        assert!(
            measure(Metric::LiveFork, &launcher, &arguments)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_metric_with_many_vms_needs_many_cpus() {
        let few = CpuList(vec![2, 3]);
        let many = CpuList((9..=47).collect());
        assert_eq!(check_cpu_count(&Metric::DEFAULT, &few), Ok(()));
        for metric in [Metric::Fleet, Metric::JailedRestore] {
            let error = check_cpu_count(&[Metric::ColdBoot, metric], &few).unwrap_err();
            assert!(error.contains(&metric.name()), "{error}");
            assert_eq!(check_cpu_count(&[metric], &many), Ok(()));
        }
    }
}
