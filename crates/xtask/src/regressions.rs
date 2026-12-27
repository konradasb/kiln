//! Performance regressions: a comparison of new benchmark results with the published ones.
//!
//! Two hosts of the same instance type are not equally fast. The other VMMs are the same programs in
//! both series, so they show the difference between the hosts. A metric is a regression only if Kiln
//! is worse than this difference explains.

use std::fmt::{self, Display, Formatter};
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::process;
use crate::readme::published_results::{Estimate, HOSTS, HostResults, MetricResults, Vmm};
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
    /// There are no published results of this kind.
    #[error("{0}")]
    NotComparable(String),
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
/// Fails if Kiln is worse for a metric, or if the results cannot be compared.
pub(crate) fn check(path: &Path) -> Result<(), RegressionError> {
    let read = |path: PathBuf| {
        fs::read_to_string(&path).map_err(|source| RegressionError::File { path, source })
    };
    let incomparable = |error: &dyn Display| RegressionError::NotComparable(error.to_string());
    let new = HostResults::parse_file(&path.display().to_string(), &read(path.to_owned())?)
        .map_err(|error| incomparable(&error))?;
    for host in &HOSTS {
        let published = read(process::workspace_root().join(host.series))?;
        let published =
            HostResults::parse(host, &published).map_err(|error| incomparable(&error))?;
        if (&published.processor, published.cpus) != (&new.processor, new.cpus) {
            continue;
        }
        let (count, regressions) = compare(&published, &new);
        if !regressions.is_empty() {
            return Err(RegressionError::Regressions {
                published: host.series,
                regressions,
            });
        }
        println!("no regression in {count} metrics of {}", host.series);
        return Ok(());
    }
    let HostResults {
        processor, cpus, ..
    } = new;
    let reason = format!("there are no published results of {processor} with {cpus} CPUs");
    Err(RegressionError::NotComparable(reason))
}

/// Returns the number of metrics in both series, and those for which Kiln has become worse.
fn compare(published: &HostResults, new: &HostResults) -> (usize, Vec<Regression>) {
    // Another version can have a different performance.
    let others = [Vmm::Firecracker, Vmm::CloudHypervisor];
    let unchanged = others.into_iter();
    let unchanged: Vec<_> = unchanged
        .filter(|&vmm| published.versions[vmm] == new.versions[vmm])
        .collect();
    let pairs = published.metrics.iter().filter_map(|before| {
        let mut metrics = new.metrics.iter();
        let now = metrics.find(|now| now.name == before.name)?;
        Some((before, now))
    });
    let pairs: Vec<_> = pairs.collect();
    let regressions = pairs.iter();
    let regressions = regressions.filter_map(|(before, now)| regression(before, now, &unchanged));
    (pairs.len(), regressions.collect())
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
        Some(now.median / before.median)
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
    use crate::readme::published_results::fixture::{metric, results};

    /// Returns the messages for a metric with these medians, before and now.
    fn messages(better: &str, before: &[f64], now: &[f64]) -> Vec<String> {
        let [before, now] =
            [before, now].map(|medians| results(&[metric("Test", better, medians)]));
        let (count, regressions) = compare(&before, &now);
        assert_eq!(count, 1);
        regressions.iter().map(Regression::to_string).collect()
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
    fn a_new_version_of_another_vmm_does_not_describe_the_host() {
        let before = results(&[metric("Test", "lower", &[4.0, 6.0])]);
        let mut now = results(&[metric("Test", "lower", &[5.0, 7.5])]);
        assert_eq!(compare(&before, &now).1.len(), 0);
        "2.0".clone_into(&mut now.versions.firecracker);
        assert_eq!(compare(&before, &now).1.len(), 1);
    }

    #[test]
    fn only_metrics_of_both_series_are_compared() {
        let before = results(&[metric("One", "lower", &[4.0])]);
        let now = results(&[metric("Two", "lower", &[5.0])]);
        assert_eq!(compare(&before, &now).0, 0);
    }
}
