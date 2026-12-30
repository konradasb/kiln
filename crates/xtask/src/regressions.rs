//! Performance regressions: a comparison of new benchmark results with the published ones.
//!
//! Two hosts of the same instance type are not equally fast. The other VMMs are the same programs
//! in both series, so they show the difference between the hosts. A metric is a regression only if
//! Kiln is worse than this difference explains.

use std::fmt::{self, Display, Formatter};
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::process;
use crate::readme::published_results::{
    Estimate, HOSTS, HostResults, MetricResults, ResultsError, Vmm,
};
use crate::readme::rounding::exact;

/// The error of the comparison.
#[derive(Debug, Error)]
pub(crate) enum RegressionError {
    /// A file cannot be read.
    #[error("{}: {source}", path.display())]
    File {
        /// The file.
        path: PathBuf,
        /// The error of the operating system.
        source: std::io::Error,
    },
    /// A file has unusable results.
    #[error(transparent)]
    Results(#[from] ResultsError),
    /// There are no published results of this processor.
    #[error("there are no published results of {processor} with {cpus} CPUs")]
    UnknownHost {
        /// The processor.
        processor: String,
        /// The number of CPUs.
        cpus: usize,
    },
    /// The new results contain none of the published metrics.
    #[error("the results have no metric of {published}")]
    NoCommonMetric {
        /// The file with the published results.
        published: &'static str,
    },
    /// Kiln has become slower.
    #[error("Kiln is worse than in {published}:\n{}", list(.regressions))]
    Regressions {
        /// The file with the published results.
        published: &'static str,
        /// The metrics.
        regressions: Vec<Regression>,
    },
}

/// A metric for which Kiln has become worse.
#[derive(Debug)]
pub(crate) struct Regression {
    /// The name.
    metric: String,
    /// The unit.
    unit: String,
    /// The published estimate.
    before: Estimate,
    /// The new estimate.
    now: Estimate,
}

impl Display for Regression {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let Self { metric, unit, .. } = self;
        let [before, now] = [self.before, self.now].map(|Estimate { median, low, high }| {
            format!("{} ({} to {})", exact(median), exact(low), exact(high))
        });
        let change = (self.now.median / self.before.median - 1.0) * 100.0;
        write!(
            formatter,
            "{metric}: {now} instead of {before} {unit}, {change:+.1}%"
        )
    }
}

/// Returns one line for each regression.
fn list(regressions: &[Regression]) -> String {
    let lines = regressions.iter();
    let lines: Vec<_> = lines.map(|regression| format!("  {regression}")).collect();
    lines.join("\n")
}

/// Compares a file of results with the published results of the same processor.
///
/// # Errors
///
/// Fails if Kiln is worse for a metric, or if no metric can be compared.
pub(crate) fn check(path: &Path) -> Result<(), RegressionError> {
    let read = |path: PathBuf| {
        fs::read_to_string(&path).map_err(|source| RegressionError::File { path, source })
    };
    let new = HostResults::parse_file(&path.display().to_string(), &read(path.to_owned())?)?;
    for host in &HOSTS {
        let published = read(process::workspace_root().join(host.series))?;
        let published = HostResults::parse(host, &published)?;
        if (&published.processor, published.cpus) != (&new.processor, new.cpus) {
            continue;
        }
        let comparison = compare(&published, &new);
        println!("{}", comparison.summary(host.series));
        return comparison.verdict(host.series);
    }
    Err(RegressionError::UnknownHost {
        processor: new.processor,
        cpus: new.cpus,
    })
}

/// The comparison of two series of the same host type.
#[derive(Debug, Default)]
struct Comparison {
    /// The number of metrics that both series have.
    count: usize,
    /// The published metrics that the new series lacks.
    missing: Vec<String>,
    /// The metrics for which Kiln has become worse.
    regressions: Vec<Regression>,
}

impl Comparison {
    /// Returns the extent of the comparison with the published file, and the missing metrics.
    fn summary(&self, published: &str) -> String {
        let mut summary = format!("compared {} metrics of {published}", self.count);
        if !self.missing.is_empty() {
            summary.push_str(", and these are not in the new results:");
            for metric in &self.missing {
                summary.push_str("\n  ");
                summary.push_str(metric);
            }
        }
        summary
    }

    /// Returns an error if there is a regression, or if no metric was compared.
    fn verdict(self, published: &'static str) -> Result<(), RegressionError> {
        if self.count == 0 {
            return Err(RegressionError::NoCommonMetric { published });
        }
        if self.regressions.is_empty() {
            return Ok(());
        }
        Err(RegressionError::Regressions {
            published,
            regressions: self.regressions,
        })
    }
}

/// Compares the metrics that both series have an estimate of Kiln for.
fn compare(published: &HostResults, new: &HostResults) -> Comparison {
    // Another version can have a different performance.
    let others = [Vmm::Firecracker, Vmm::CloudHypervisor];
    let unchanged = others.into_iter();
    let unchanged: Vec<_> = unchanged
        .filter(|&vmm| published.versions[vmm] == new.versions[vmm])
        .collect();
    let has_kiln = |metric: &&MetricResults| metric.estimates[Vmm::Kiln].is_some();
    let mut comparison = Comparison::default();
    for before in published.metrics.iter().filter(has_kiln) {
        let mut metrics = new.metrics.iter().filter(has_kiln);
        let Some(now) = metrics.find(|now| now.name == before.name) else {
            comparison.missing.push(before.name.clone());
            continue;
        };
        comparison.count = comparison.count.saturating_add(1);
        let regression = regression(before, now, &unchanged);
        comparison.regressions.extend(regression);
    }
    comparison
}

/// Returns the regression of a metric, if there is one.
fn regression(
    published: &MetricResults,
    new: &MetricResults,
    unchanged: &[Vmm],
) -> Option<Regression> {
    let before = published.estimates[Vmm::Kiln]?;
    let now = new.estimates[Vmm::Kiln]?;
    let is_worse_than = |expected: Estimate| expected.beats(&now, new.better);
    let differences = unchanged.iter().filter_map(|&vmm| {
        let (before, now) = (published.estimates[vmm]?, new.estimates[vmm]?);
        let difference = now.median / before.median;
        // A median of 0 says nothing about the speed of the host.
        (difference.is_finite() && difference > 0.0).then_some(difference)
    });
    let mut expected = differences.map(|difference| before.scaled(difference));
    let is_regression = is_worse_than(before) && expected.all(is_worse_than);
    is_regression.then(|| Regression {
        metric: new.name.clone(),
        unit: new.unit.clone(),
        before,
        now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::readme::published_results::fixture::{document, metric, results};

    /// Returns the messages for a metric with these medians, before and now.
    fn messages(better: &str, before: &[f64], now: &[f64]) -> Vec<String> {
        let [before, now] =
            [before, now].map(|medians| results(&[metric("Test", better, medians)]));
        let comparison = compare(&before, &now);
        assert_eq!(comparison.count, 1);
        comparison
            .regressions
            .iter()
            .map(Regression::to_string)
            .collect()
    }

    #[test]
    fn a_regression_has_a_separate_interval() {
        let expected = "Test: 5.00 (4.50 to 5.50) instead of 4.00 (3.60 to 4.40) ms, +25.0%";
        assert_eq!(messages("lower", &[4.0], &[5.0]), [expected]);
        assert_eq!(messages("lower", &[4.0], &[4.5]).len(), 0);
        assert_eq!(messages("lower", &[5.0], &[4.0]).len(), 0);
        assert_eq!(messages("higher", &[5.0], &[4.0]).len(), 1);
        assert_eq!(messages("higher", &[4.0], &[5.0]).len(), 0);
    }

    #[test]
    fn a_slower_host_causes_no_regression() {
        // Firecracker shows that the host is slower.
        assert_eq!(
            messages("lower", &[4.0, 6.0, 8.0], &[5.0, 7.5, 8.0]).len(),
            0
        );
        assert_eq!(
            messages("lower", &[4.0, 6.0, 8.0], &[5.0, 6.0, 8.0]).len(),
            1
        );
        // On a faster host, Kiln is as fast as before. This is not worse than the published result.
        assert_eq!(
            messages("lower", &[4.0, 6.0, 8.0], &[4.0, 4.0, 6.0]).len(),
            0
        );
    }

    #[test]
    fn a_median_of_zero_does_not_hide_a_regression() {
        for (before, now) in [(0.0, 6.0), (0.0, 0.0)] {
            assert_eq!(messages("lower", &[4.0, before], &[5.0, now]).len(), 1);
        }
        assert_eq!(messages("higher", &[5.0, 6.0], &[4.0, 0.0]).len(), 1);
    }

    #[test]
    fn a_new_version_of_another_vmm_does_not_describe_the_host() {
        let before = results(&[metric("Test", "lower", &[4.0, 6.0])]);
        let mut now = results(&[metric("Test", "lower", &[5.0, 7.5])]);
        assert_eq!(compare(&before, &now).regressions.len(), 0);
        "2.0".clone_into(&mut now.versions.firecracker);
        assert_eq!(compare(&before, &now).regressions.len(), 1);
    }

    #[test]
    fn metrics_that_are_not_compared_are_listed() {
        let before = [("One", 4.0), ("Two", 4.0), ("Three", 4.0)];
        let before = before.map(|(name, median)| metric(name, "lower", &[median]));
        let mut without_kiln = metric("Two", "lower", &[4.0, 4.0]);
        without_kiln["results"].as_array_mut().unwrap().remove(0);
        let now = [metric("One", "lower", &[4.0]), without_kiln];
        let comparison = compare(&results(&before), &results(&now));
        assert_eq!(
            comparison.summary("a.json"),
            "compared 1 metrics of a.json, and these are not in the new results:\n  Two\n  Three"
        );
        comparison.verdict("a.json").unwrap();
    }

    #[test]
    fn a_comparison_without_a_common_metric_fails() {
        let before = results(&[metric("One", "lower", &[4.0])]);
        let now = results(&[metric("Two", "lower", &[5.0])]);
        let error = compare(&before, &now).verdict("a.json").unwrap_err();
        assert_eq!(error.to_string(), "the results have no metric of a.json");
    }

    #[test]
    fn unusable_results_fail_the_check() {
        let name = format!("kiln-regressions-{}.json", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::write(&path, "{").unwrap();
        let error = check(&path).unwrap_err();
        assert!(matches!(error, RegressionError::Results(_)), "{error}");
        fs::write(&path, document(&[]).to_string()).unwrap();
        let error = check(&path).unwrap_err();
        assert!(
            matches!(error, RegressionError::UnknownHost { cpus: 96, .. }),
            "{error}"
        );
        fs::remove_file(&path).unwrap();
    }
}
