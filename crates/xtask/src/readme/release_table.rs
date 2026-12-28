//! The table of `docs/BENCHMARKS.md` with the main results of each release.

use std::collections::BTreeMap;

use super::published_results::{
    ANSWER, CLONES, COLD_BOOT, FORK_ONE, FORK_TEN, Host, HostResults, MIGRATION, MetricResults,
    OVERHEAD, PAUSE, RESTORE, ResultsError, SNAPSHOT, Vmm,
};
use super::rounding::exact;

/// The metrics of the table, which are those of the chart in the README.
const METRICS: [&str; 10] = [
    COLD_BOOT, OVERHEAD, FORK_ONE, FORK_TEN, RESTORE, ANSWER, SNAPSHOT, PAUSE, MIGRATION, CLONES,
];

/// The number of a release, such as `1.0.0`. The order is that of the releases.
type Version = [u64; 3];

/// Returns the table with the results of Kiln in the series of each host: a line for each metric
/// and release, and a column for each host.
pub(super) fn table(hosts: &[(&Host, Vec<HostResults>)]) -> Result<String, ResultsError> {
    let names = hosts
        .iter()
        .map(|(host, _)| format!(" {}, `{}` |", host.name, host.instance));
    let names: String = names.collect();
    let columns = "---:|".repeat(hosts.len());
    let mut table = format!("| | Release |{names}\n|---|---|{columns}\n");
    let hosts = hosts.iter().map(|(_, series)| by_release(series));
    let hosts: Vec<_> = hosts.collect::<Result<_, _>>()?;
    let mut releases: Vec<_> = hosts.iter().flat_map(BTreeMap::keys).copied().collect();
    releases.sort_unstable();
    releases.dedup();
    for name in METRICS {
        for &release in &releases {
            let metrics = hosts.iter().map(|host| measured(host.get(&release)?, name));
            let metrics: Vec<_> = metrics.collect();
            table.push_str(&line(name, release, &metrics));
        }
    }
    Ok(table)
}

/// Returns the line of a metric and a release, which is empty if no host has a result.
fn line(name: &str, release: Version, metrics: &[Option<&MetricResults>]) -> String {
    let Some(measured) = metrics.iter().flatten().next() else {
        return String::new();
    };
    let [major, minor, patch] = release;
    let cells: String = metrics.iter().map(|metric| cell(*metric)).collect();
    let unit = &measured.unit;
    format!("| {name}, {unit} | {major}.{minor}.{patch} |{cells}\n")
}

/// Returns the series of a host by their release.
fn by_release(series: &[HostResults]) -> Result<BTreeMap<Version, &HostResults>, ResultsError> {
    let mut releases = BTreeMap::new();
    for results in series {
        let version = &results.versions[Vmm::Kiln];
        let number = release_number(version).ok_or_else(|| ResultsError::NoRelease {
            path: results.path.clone(),
            version: version.clone(),
        })?;
        if let Some(other) = releases.insert(number, results) {
            return Err(ResultsError::RepeatedRelease {
                version: version.clone(),
                first: other.path.clone(),
                second: results.path.clone(),
            });
        }
    }
    Ok(releases)
}

/// Returns the number of a release, or `None` for any other version.
fn release_number(version: &str) -> Option<Version> {
    let parts = version.split('.').map(|part| part.parse().ok());
    parts.collect::<Option<Vec<_>>>()?.try_into().ok()
}

/// Returns the results of a metric that has an estimate of Kiln.
fn measured<'a>(results: &'a HostResults, name: &str) -> Option<&'a MetricResults> {
    let mut metrics = results.metrics.iter();
    metrics.find(|metric| metric.name == name && metric.estimates[Vmm::Kiln].is_some())
}

/// Returns the median and the interval of Kiln, or a dash if the metric was not measured.
fn cell(metric: Option<&MetricResults>) -> String {
    let estimate = metric.and_then(|metric| metric.estimates[Vmm::Kiln]);
    estimate.map_or_else(
        || " – |".to_owned(),
        |estimate| {
            let [median, low, high] = [estimate.median, estimate.low, estimate.high].map(exact);
            format!(" {median}<br>{low} to {high} |")
        },
    )
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::super::published_results::fixture::{metric, results};
    use super::super::published_results::{HEADLINE_HOST, HOSTS};
    use super::*;

    /// Returns the results of a version of Kiln.
    fn series(version: &str, metrics: &[Value]) -> HostResults {
        let mut results = results(metrics);
        version.clone_into(&mut results.versions.kiln);
        results
    }

    /// Returns the results of a version whose only metric is the cold boot.
    fn boot(version: &str, median: f64) -> HostResults {
        series(version, &[metric(COLD_BOOT, "lower", &[median, 90.0])])
    }

    #[test]
    fn releases_are_in_the_order_of_their_numbers() {
        let intel = vec![boot("1.10.0", 50.0), boot("1.9.0", 60.0)];
        let amd = vec![boot("1.10.0", 40.0)];
        let table = table(&[(&HOSTS[0], intel), (&HOSTS[1], amd)]).unwrap();
        let expected = "\
| | Release | Intel, `m7i.metal-24xl` | AMD, `c8a.metal-24xl` |
|---|---|---:|---:|
| Cold boot, ms | 1.9.0 | 60.00<br>54.00 to 66.00 | – |
| Cold boot, ms | 1.10.0 | 50.00<br>45.00 to 55.00 | 40.00<br>36.00 to 44.00 |
";
        assert_eq!(table, expected);
    }

    #[test]
    fn a_metric_without_results_of_kiln_has_no_line() {
        let mut without_kiln = metric(PAUSE, "lower", &[1.0, 2.0]);
        without_kiln["results"].as_array_mut().unwrap().remove(0);
        let series = vec![series("1.0.0", &[without_kiln])];
        let table = table(&[(HEADLINE_HOST, series)]).unwrap();
        assert_eq!(table.lines().count(), 2, "{table}");
    }

    #[test]
    fn two_series_of_one_release_are_refused() {
        let series = vec![boot("1.0.0", 50.0), boot("1.0.0", 60.0)];
        let error = table(&[(HEADLINE_HOST, series)]).unwrap_err();
        assert!(
            matches!(&error, ResultsError::RepeatedRelease { version, .. } if version == "1.0.0"),
            "{error}"
        );
    }

    #[test]
    fn a_version_that_is_no_release_is_refused() {
        for version in ["1.0", "1.0.0.1", "1.1.0-dev", ""] {
            let error = table(&[(HEADLINE_HOST, vec![boot(version, 50.0)])]).unwrap_err();
            assert!(matches!(error, ResultsError::NoRelease { .. }), "{error}");
        }
    }
}
