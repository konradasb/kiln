//! A file of the benchmark harness: the samples and the estimates of one series.

use serde::Deserialize;
use thiserror::Error;

use super::{HostResults, MetricResults, PerVmm, RUNS, Vmm};

/// The error of a series that cannot be published.
#[derive(Debug, Error)]
pub(crate) enum ResultsError {
    /// A file is not JSON.
    #[error("{path}: {source}")]
    Json {
        /// The file.
        path: String,
        /// The error of the parser.
        source: serde_json::Error,
    },
    /// A file lacks an estimate.
    #[error("{path} has no estimate of {} for {metric:?}", vmm.name())]
    MissingEstimate {
        /// The file.
        path: String,
        /// The name of the metric.
        metric: &'static str,
        /// The VMM.
        vmm: Vmm,
    },
    /// An estimate is not of the published number of runs.
    #[error("{path} has {count} samples of {} for {metric:?} instead of {RUNS}", vmm.name())]
    RunCount {
        /// The file.
        path: String,
        /// The name of the metric.
        metric: String,
        /// The VMM.
        vmm: Vmm,
        /// The number of samples.
        count: usize,
    },
    /// A file lacks the version of a VMM.
    #[error("{path} has no version of {}", vmm.name())]
    MissingVersion {
        /// The file.
        path: String,
        /// The VMM.
        vmm: Vmm,
    },
    /// A series of a release is of a version that is not a release.
    #[error("{path} has results of Kiln {version}, which is not the number of a release")]
    NoRelease {
        /// The file.
        path: String,
        /// The version.
        version: String,
    },
    /// Two series of a host are of the same release.
    #[error("{first} and {second} both have results of Kiln {version}: keep one of them")]
    RepeatedRelease {
        /// The version.
        version: String,
        /// The first file.
        first: String,
        /// The second file.
        second: String,
    },
    /// No section of the result page contains a metric.
    #[error("{path} has the metric {metric:?}, which belongs to no section of the result page")]
    UnknownMetric {
        /// The file.
        path: String,
        /// The name of the metric.
        metric: String,
    },
    /// The chart claims an advantage of Kiln that the results do not show.
    #[error("the chart claims an advantage for {metric:?}, but Kiln is not the best")]
    NotAhead {
        /// The name of the metric.
        metric: &'static str,
    },
}

/// The direction in which a metric improves.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Better {
    /// Such as a duration.
    Lower,
    /// Such as a throughput.
    Higher,
}

/// The median of the runs of a VMM, with its 95% interval.
#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct Estimate {
    /// The median.
    pub(crate) median: f64,
    /// The lower end of the interval.
    pub(crate) low: f64,
    /// The upper end of the interval.
    pub(crate) high: f64,
}

impl Estimate {
    /// Returns the estimate for a host that changes every value by this factor.
    pub(crate) fn scaled(&self, factor: f64) -> Self {
        Self {
            median: self.median * factor,
            low: self.low * factor,
            high: self.high * factor,
        }
    }

    /// Whether the interval lies entirely on the better side of the other interval.
    pub(crate) fn beats(&self, other: &Self, better: Better) -> bool {
        match better {
            Better::Lower => self.high < other.low,
            Better::Higher => self.low > other.high,
        }
    }
}

/// The file of a series.
#[derive(Deserialize)]
struct Document {
    /// The host.
    host: HostDescription,
    /// The metrics, in the order of their measurement.
    metrics: Vec<DocumentMetric>,
}

/// The host of a series.
#[derive(Deserialize)]
struct HostDescription {
    /// The processor, as reported by the kernel.
    processor: String,
    /// The number of CPUs.
    cpus: usize,
    /// The settings that affect the clock rate.
    clock: Vec<String>,
    /// The kernel release.
    kernel: String,
    /// The versions of the VMMs, for example `Firecracker v1.19.0`.
    versions: Vec<String>,
}

/// A metric of a series.
#[derive(Deserialize)]
struct DocumentMetric {
    /// The name.
    metric: String,
    /// The unit.
    unit: String,
    /// The direction in which it improves.
    better: Better,
    /// The results of the VMMs that support the metric.
    results: Vec<DocumentResult>,
}

/// The result of a VMM for a metric.
#[derive(Deserialize)]
struct DocumentResult {
    /// The key of the VMM.
    vmm: String,
    /// The samples.
    samples: Vec<f64>,
    /// The estimate, which requires a minimum number of samples.
    estimate: Option<Estimate>,
}

/// Parses the file of a series. Every estimate must be of the published number of runs.
pub(super) fn parse(path: &str, content: &str) -> Result<HostResults, ResultsError> {
    let document: Document =
        serde_json::from_str(content).map_err(|source| ResultsError::Json {
            path: path.to_owned(),
            source,
        })?;
    let version = |vmm| version(path, &document.host.versions, vmm);
    let versions = PerVmm {
        kiln: version(Vmm::Kiln)?,
        firecracker: version(Vmm::Firecracker)?,
        cloud_hypervisor: version(Vmm::CloudHypervisor)?,
    };
    let metrics = document.metrics.into_iter();
    Ok(HostResults {
        path: path.to_owned(),
        processor: document.host.processor,
        cpus: document.host.cpus,
        clock: document.host.clock,
        kernel: document.host.kernel,
        versions,
        metrics: metrics
            .map(|metric| metric.results(path))
            .collect::<Result<_, _>>()?,
    })
}

impl DocumentMetric {
    /// Returns the estimate of each VMM.
    fn results(self, path: &str) -> Result<MetricResults, ResultsError> {
        let estimate = |vmm: Vmm| {
            let Some(result) = self.results.iter().find(|result| result.vmm == vmm.key()) else {
                return Ok(None);
            };
            let count = result.samples.len();
            if count != RUNS || result.estimate.is_none() {
                return Err(ResultsError::RunCount {
                    path: path.to_owned(),
                    metric: self.metric.clone(),
                    vmm,
                    count,
                });
            }
            Ok(result.estimate)
        };
        let estimates = PerVmm {
            kiln: estimate(Vmm::Kiln)?,
            firecracker: estimate(Vmm::Firecracker)?,
            cloud_hypervisor: estimate(Vmm::CloudHypervisor)?,
        };
        Ok(MetricResults {
            name: self.metric,
            unit: self.unit,
            better: self.better,
            estimates,
        })
    }
}

/// Returns the version of a VMM without its prefix.
fn version(path: &str, versions: &[String], vmm: Vmm) -> Result<String, ResultsError> {
    let mut versions = versions
        .iter()
        .filter_map(|version| version.split_once(' '));
    versions
        .find(|(name, _)| name.eq_ignore_ascii_case(vmm.key()))
        .map(|(_, version)| version.trim_start_matches('v').to_owned())
        .ok_or(ResultsError::MissingVersion {
            path: path.to_owned(),
            vmm,
        })
}
