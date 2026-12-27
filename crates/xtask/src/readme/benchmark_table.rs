//! The table of `docs/BENCHMARKS.md` that compares the hosts.

use super::published_results::{Host, HostResults, MetricResults, Standing};
use super::rounding::headline;

/// Returns the table that compares Kiln with the better of the other VMMs on every host, for all
/// metrics that another VMM supports too.
pub(super) fn complete_comparison(hosts: &[(&Host, HostResults)]) -> String {
    let mut table = comparison_heading(hosts);
    let first = hosts.first().map(|(_, results)| results.metrics.iter());
    for metric in first.into_iter().flatten() {
        if metric.standing().is_none() {
            continue;
        }
        let cells = hosts.iter().map(|(_, results)| {
            let mut metrics = results.metrics.iter();
            let same = metrics.find(|other| other.name == metric.name);
            same.and_then(MetricResults::standing)
                .map_or_else(|| "–".to_owned(), comparison)
        });
        let cells: Vec<_> = cells.collect();
        table.push_str(&line(&metric.name, &cells));
    }
    table
}

/// Returns a line of a table.
fn line(label: &str, cells: &[String]) -> String {
    format!("| {label} | {} |\n", cells.join(" | "))
}

/// Returns the first lines of a comparison: a column for each host.
fn comparison_heading(hosts: &[(&Host, HostResults)]) -> String {
    let names: Vec<_> = hosts
        .iter()
        .map(|(host, _)| format!("{}, `{}`", host.name, host.instance))
        .collect();
    let columns = "---:|".repeat(hosts.len());
    format!("| | {} |\n|---|{columns}\n", names.join(" | "))
}

/// Returns the text of a cell.
fn comparison(standing: Standing) -> String {
    match standing {
        Standing::Ahead(factor) => format!("**{}× better**", factor_text(factor)),
        Standing::Level => "level".to_owned(),
        Standing::Behind(factor) => format!("{}× worse", factor_text(factor)),
    }
}

/// Returns a factor with two decimals below 2, where one decimal would hide a small difference.
fn factor_text(factor: f64) -> String {
    if factor < 2.0 {
        format!("{factor:.2}")
    } else {
        headline(factor)
    }
}

#[cfg(test)]
mod tests {
    use super::super::published_results::HEADLINE_HOST;
    use super::super::published_results::fixture::{metric, results};
    use super::*;

    #[test]
    fn a_comparison_names_the_factor_of_each_host() {
        let host = |medians: &[f64]| {
            let disk = metric("Disk", "higher", medians);
            (
                HEADLINE_HOST,
                results(&[disk, metric("Fork", "lower", &[7.0])]),
            )
        };
        let table = complete_comparison(&[
            host(&[30.0, 10.0, 5.0]),
            host(&[10.0, 10.5, 5.0]),
            host(&[10.0, 15.0, 5.0]),
        ]);
        let last = table.lines().last().unwrap();
        assert_eq!(last, "| Disk | **3.0× better** | level | 1.50× worse |");
    }
}
