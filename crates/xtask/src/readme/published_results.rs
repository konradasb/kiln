//! The benchmark results that the documentation publishes.
//!
//! `docs/benchmarks/` keeps the samples of every series, so several files have a median for the
//! same metric. The constants below name the current file of each host. New results change them
//! together with the numbers in the text of the README and of `docs/BENCHMARKS.md`. The files of
//! earlier releases stay, for the table that compares the releases.

#[cfg(test)]
pub(crate) mod fixture;
mod series;

use std::ops::Index;
use std::path::Path;

pub(crate) use series::{Better, Estimate, ResultsError};

/// A host of the published benchmarks.
#[derive(Debug)]
pub(crate) struct Host {
    /// The short name in tables.
    pub(crate) name: &'static str,
    /// The instance type.
    pub(crate) instance: &'static str,
    /// The processor. The harness reports only numbers for processors of Arm.
    pub(crate) processor: &'static str,
    /// The file with the samples, relative to the workspace root.
    pub(crate) series: &'static str,
    /// The page with all results, relative to the workspace root.
    pub(crate) page: &'static str,
}

impl Host {
    /// Returns whether a file in `docs/benchmarks` is a series of this host. Its name is a date and
    /// the name of the page, such as `2026-12-27-aws-intel.json`.
    pub(crate) fn has_series(&self, file_name: &str) -> bool {
        let page = Path::new(self.page).file_stem();
        let page = page.and_then(|name| name.to_str());
        let date = page.and_then(|page| file_name.strip_suffix(".json")?.strip_suffix(page));
        date.is_some_and(|date| {
            let is_part = |letter: char| letter.is_ascii_digit() || letter == '-';
            date.ends_with('-') && date.chars().all(is_part)
        })
    }
}

/// The version of the measured builds of Kiln, unless it was a release. A build between two
/// releases reports the version of the last one.
pub(crate) const DEVELOPMENT_VERSION: Option<&str> = None;

/// The host of the chart and of the first table in the README.
pub(crate) const HEADLINE_HOST: &Host = &HOSTS[0];

/// The hosts, in the order of the documentation.
pub(crate) const HOSTS: [Host; 3] = [
    Host {
        name: "Intel",
        instance: "m7i.metal-24xl",
        processor: "Intel Xeon Platinum 8488C",
        series: "docs/benchmarks/2026-12-27-aws-intel.json",
        page: "docs/benchmarks/aws-intel.md",
    },
    Host {
        name: "AMD",
        instance: "c8a.metal-24xl",
        processor: "AMD EPYC 9R45",
        series: "docs/benchmarks/2026-12-27-aws-amd.json",
        page: "docs/benchmarks/aws-amd.md",
    },
    Host {
        name: "Graviton3",
        instance: "c7g.metal",
        processor: "AWS Graviton3 (Arm Neoverse V1)",
        series: "docs/benchmarks/2026-12-27-aws-arm.json",
        page: "docs/benchmarks/aws-arm.md",
    },
];

/// The number of runs behind each median.
pub(crate) const RUNS: usize = 30;

/// The time from the restore request until the guest runs, in milliseconds.
pub(crate) const RESTORE: &str = "Restore to running, 512 MiB";

/// The time from the snapshot request until the snapshot is on disk, in milliseconds.
pub(crate) const SNAPSHOT: &str = "Snapshot create, 4 GiB";

/// The host memory that a VM needs in addition to the memory of its guest, in MiB.
pub(crate) const OVERHEAD: &str = "Memory overhead per VM";

/// The time from the restore request until the guest answers on vsock, in milliseconds.
pub(crate) const ANSWER: &str = "Restore to answering on vsock, 512 MiB";

/// The time for which a guest does not run during a snapshot, in milliseconds.
pub(crate) const PAUSE: &str = "Guest pause for a snapshot, 512 MiB";

/// The duration of a live migration between two processes on one host, in milliseconds.
pub(crate) const MIGRATION: &str = "Live migration, 512 MiB";

/// The host memory of 50 clones, in MiB.
pub(crate) const CLONES: &str = "50 restored clones of an idle 1 GiB guest: total host memory";

/// The time from the start of the VMM until the init process of Linux runs, in milliseconds.
pub(crate) const COLD_BOOT: &str = "Cold boot";

/// The time from the start of the fork command until the clone runs, in milliseconds.
pub(crate) const FORK_ONE: &str = "Fork: command to child running, 512 MiB";

/// The time from the start of the fork command until all ten clones run, in milliseconds.
pub(crate) const FORK_TEN: &str = "Fork: command to 10 children running, 512 MiB";

/// A VMM in the comparison.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Vmm {
    /// Kiln.
    Kiln,
    /// Firecracker.
    Firecracker,
    /// Cloud Hypervisor.
    CloudHypervisor,
}

impl Vmm {
    /// All VMMs, in the order of the README.
    pub(crate) const ALL: [Self; 3] = [Self::Kiln, Self::Firecracker, Self::CloudHypervisor];

    /// Returns the name for people.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Kiln => "Kiln",
            Self::Firecracker => "Firecracker",
            Self::CloudHypervisor => "Cloud Hypervisor",
        }
    }

    /// Returns the name in the results.
    fn key(self) -> &'static str {
        match self {
            Self::Kiln => "kiln",
            Self::Firecracker => "firecracker",
            Self::CloudHypervisor => "cloud-hypervisor",
        }
    }
}

/// One value for each VMM.
#[derive(Debug)]
pub(crate) struct PerVmm<T> {
    /// The value for Kiln.
    pub(crate) kiln: T,
    /// The value for Firecracker.
    pub(crate) firecracker: T,
    /// The value for Cloud Hypervisor.
    pub(crate) cloud_hypervisor: T,
}

impl<T> Index<Vmm> for PerVmm<T> {
    type Output = T;

    fn index(&self, vmm: Vmm) -> &T {
        match vmm {
            Vmm::Kiln => &self.kiln,
            Vmm::Firecracker => &self.firecracker,
            Vmm::CloudHypervisor => &self.cloud_hypervisor,
        }
    }
}

/// The results of a host.
#[derive(Debug)]
pub(crate) struct HostResults {
    /// The file.
    pub(crate) path: String,
    /// The processor, as reported by the kernel.
    pub(crate) processor: String,
    /// The number of CPUs.
    pub(crate) cpus: usize,
    /// The settings that affect the clock rate.
    pub(crate) clock: Vec<String>,
    /// The kernel release.
    pub(crate) kernel: String,
    /// The versions of the VMMs.
    pub(crate) versions: PerVmm<String>,
    /// The metrics, in the order of their measurement.
    pub(crate) metrics: Vec<MetricResults>,
}

/// The estimates for a metric.
#[derive(Debug)]
pub(crate) struct MetricResults {
    /// The name.
    pub(crate) name: String,
    /// The unit.
    pub(crate) unit: String,
    /// The direction in which the metric improves.
    pub(crate) better: Better,
    /// The estimate of each VMM that supports the metric.
    pub(crate) estimates: PerVmm<Option<Estimate>>,
}

/// How Kiln compares with the better of the other VMMs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Standing {
    /// Kiln is better by this factor, and the intervals do not overlap.
    Ahead(f64),
    /// The intervals overlap.
    Level,
    /// Another VMM is better by this factor, and the intervals do not overlap.
    Behind(f64),
}

impl HostResults {
    /// Parses the content of the file of a host.
    pub(crate) fn parse(host: &Host, content: &str) -> Result<Self, ResultsError> {
        Self::parse_file(host.series, content)
    }

    /// Parses the content of a file of the benchmark harness. Errors contain the path.
    pub(crate) fn parse_file(path: &str, content: &str) -> Result<Self, ResultsError> {
        series::parse(path, content)
    }

    /// Returns the results for a metric.
    pub(crate) fn metric(&self, name: &'static str) -> Result<&MetricResults, ResultsError> {
        let mut metrics = self.metrics.iter();
        metrics
            .find(|metric| metric.name == name)
            .ok_or(ResultsError::MissingEstimate {
                path: self.path.clone(),
                metric: name,
                vmm: Vmm::Kiln,
            })
    }

    /// Returns the median of a VMM for a metric.
    pub(crate) fn median(&self, name: &'static str, vmm: Vmm) -> Result<f64, ResultsError> {
        let estimate = self.metric(name)?.estimates[vmm];
        estimate
            .map(|estimate| estimate.median)
            .ok_or(ResultsError::MissingEstimate {
                path: self.path.clone(),
                metric: name,
                vmm,
            })
    }
}

impl MetricResults {
    /// Returns the VMM whose 95% interval is better than those of the others without an overlap.
    /// This includes a VMM that alone supports the metric.
    pub(crate) fn best(&self) -> Option<Vmm> {
        Vmm::ALL.into_iter().find(|&vmm| {
            let mut others = Vmm::ALL.into_iter().filter(|&other| other != vmm);
            others.all(|other| self.beats(vmm, other))
        })
    }

    /// Returns whether the interval of a VMM is better than that of another one without an overlap.
    /// A VMM that does not support the metric is beaten by those that do.
    fn beats(&self, vmm: Vmm, other: Vmm) -> bool {
        match (self.estimates[vmm], self.estimates[other]) {
            (Some(one), Some(other)) => one.beats(&other, self.better),
            (one, _) => one.is_some(),
        }
    }

    /// Returns how Kiln compares with the better of the others, or `None` if there are none.
    pub(crate) fn standing(&self) -> Option<Standing> {
        let kiln = self.estimates[Vmm::Kiln]?;
        let others = [Vmm::Firecracker, Vmm::CloudHypervisor];
        let medians = others
            .iter()
            .filter_map(|&vmm| self.estimates[vmm])
            .map(|estimate| estimate.median);
        let ratio = match self.better {
            Better::Lower => medians.reduce(f64::min)? / kiln.median,
            Better::Higher => kiln.median / medians.reduce(f64::max)?,
        };
        Some(if others.iter().all(|&vmm| self.beats(Vmm::Kiln, vmm)) {
            Standing::Ahead(ratio)
        } else if others
            .iter()
            .any(|&vmm| self.estimates[vmm].is_some() && self.beats(vmm, Vmm::Kiln))
        {
            Standing::Behind(ratio.recip())
        } else {
            Standing::Level
        })
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{document, metric, results};
    use super::*;

    /// Returns the standing of Kiln for these medians.
    fn standing(better: &str, medians: &[f64]) -> Option<Standing> {
        results(&[metric("Test", better, medians)]).metrics[0].standing()
    }

    #[test]
    fn versions_have_no_prefix() {
        let versions = results(&[]).versions;
        let versions = Vmm::ALL.map(|vmm| versions[vmm].clone());
        assert_eq!(versions, ["1.0.0", "1.0", "2.0"]);
    }

    #[test]
    fn standing_requires_separate_intervals() {
        assert_eq!(
            standing("lower", &[4.0, 6.0, 8.0]),
            Some(Standing::Ahead(1.5))
        );
        assert_eq!(
            standing("higher", &[4.0, 8.0, 6.0]),
            Some(Standing::Behind(2.0))
        );
        assert_eq!(standing("lower", &[5.5, 6.0, 8.0]), Some(Standing::Level));
        assert_eq!(standing("lower", &[4.0]), None);
    }

    #[test]
    fn best_vmm_has_a_separate_interval() {
        let best =
            |better, medians: &[f64]| results(&[metric("Test", better, medians)]).metrics[0].best();
        assert_eq!(best("lower", &[4.0, 6.0, 8.0]), Some(Vmm::Kiln));
        assert_eq!(best("higher", &[4.0, 8.0, 6.0]), Some(Vmm::Firecracker));
        assert_eq!(best("higher", &[4.0, 7.5, 8.0]), None);
        assert_eq!(best("lower", &[4.0]), Some(Vmm::Kiln));
    }

    #[test]
    fn series_of_a_host_have_a_date_and_the_name_of_its_page() {
        let names = [
            ("2027-02-01-aws-intel.json", true),
            ("2027-02-01-aws-amd.json", false),
            ("2027-02-01-boot-aws-intel.json", false),
            ("aws-intel.json", false),
            ("aws-intel.md", false),
        ];
        for (name, expected) in names {
            assert_eq!(HOSTS[0].has_series(name), expected, "{name}");
        }
        for host in &HOSTS {
            let (_, name) = host.series.rsplit_once('/').unwrap();
            assert!(host.has_series(name), "{name}");
        }
    }

    #[test]
    fn unusable_series_are_refused() {
        let parse = |content: &str| HostResults::parse(HEADLINE_HOST, content).unwrap_err();
        assert!(matches!(parse("{"), ResultsError::Json { .. }));

        let mut short = metric("Test", "lower", &[4.0, 6.0, 8.0]);
        short["results"][1]["samples"] = [6.0; 5].as_slice().into();
        let error = parse(&document(&[short]).to_string());
        assert!(
            matches!(error, ResultsError::RunCount { count: 5, .. }),
            "{error}"
        );

        let error = results(&[]).metric(RESTORE).unwrap_err();
        assert!(error.to_string().contains(RESTORE));
    }
}
