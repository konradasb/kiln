//! The metrics that queries can use, with their labels.
//!
//! The source is the table in `docs/metrics.md`. A test of `kiln-command-line` compares the names
//! in it with the output of Kiln, and a test here compares the labels with the code.

use std::collections::{BTreeMap, BTreeSet};

use crate::read;

/// The document with the table of metrics.
const DOCUMENT: &str = "docs/metrics.md";

/// The code that writes the metrics.
const CODE: [&str; 4] = [
    "crates/kiln-command-line/src/state_metrics.rs",
    "crates/kiln-command-line/src/one_vm/metrics.rs",
    "crates/kiln-command-line/src/one_vm/metrics/device_metrics.rs",
    "crates/kiln-command-line/src/one_vm/metrics/hypervisor_metrics.rs",
];

/// The labels that Prometheus adds to each sample.
const TARGET_LABELS: [&str; 2] = ["instance", "job"];

/// The metrics of other programs that the files use, with their labels: the node exporter, and the
/// alerts of Prometheus.
const FOREIGN_METRICS: [(&str, &[&str]); 4] = [
    ("node_textfile_mtime_seconds", &["file"]),
    ("node_systemd_unit_state", &["name", "state", "type"]),
    (
        "ALERTS",
        &[
            "alertname",
            "alertstate",
            "severity",
            "vm",
            "disk",
            "pmem",
            "share",
            "name",
        ],
    ),
    (
        "ALERTS_FOR_STATE",
        &[
            "alertname",
            "severity",
            "vm",
            "disk",
            "pmem",
            "share",
            "name",
        ],
    ),
];

/// The labels of each time series, by its name.
#[derive(Debug)]
pub(crate) struct Metrics(BTreeMap<String, BTreeSet<String>>);

impl Metrics {
    /// Returns the metrics that Kiln exports, and the metrics of other programs.
    pub(crate) fn documented() -> Self {
        let mut metrics = Self(BTreeMap::new());
        for (name, labels) in FOREIGN_METRICS {
            metrics.insert(name, labels);
        }
        for (name, labels, description) in table(&read(DOCUMENT)) {
            let mut labels: Vec<_> = labels.iter().map(String::as_str).collect();
            labels.push("vm");
            if description.contains("Histogram") {
                metrics.insert(&format!("{name}_sum"), &labels);
                metrics.insert(&format!("{name}_count"), &labels);
                labels.push("le");
                metrics.insert(&format!("{name}_bucket"), &labels);
            } else {
                metrics.insert(&name, &labels);
            }
        }
        metrics
    }

    /// Adds a metric.
    fn insert(&mut self, name: &str, labels: &[&str]) {
        let labels = labels.iter().chain(&TARGET_LABELS);
        let labels = labels.map(|label| (*label).to_owned()).collect();
        self.0.insert(name.to_owned(), labels);
    }

    /// Returns the labels of a metric, if it exists.
    pub(crate) fn labels(&self, name: &str) -> Option<&BTreeSet<String>> {
        self.0.get(name)
    }
}

/// Returns the names in the table of metrics, with their own labels and descriptions.
fn table(document: &str) -> Vec<(String, BTreeSet<String>, String)> {
    let rows = document.lines().filter(|line| line.starts_with("| `kiln_"));
    rows.map(|row| {
        let cells: Vec<_> = row.splitn(4, '|').map(str::trim).collect();
        let code = |cell: &str| {
            cell.split('`')
                .skip(1)
                .step_by(2)
                .map(str::to_owned)
                .collect()
        };
        let labels: BTreeSet<_> = code(cells[2]);
        (cells[1].replace('`', ""), labels, cells[3].to_owned())
    })
    .collect()
}

/// Returns the string literals in code, each with the character before and after it.
fn literals(code: &str) -> Vec<(Option<char>, &str, Option<char>)> {
    let parts: Vec<_> = code.split('"').collect();
    let literals = parts.windows(3).step_by(2);
    literals
        .map(|part| (part[0].chars().last(), part[1], part[2].chars().next()))
        .collect()
}

#[test]
fn the_documented_labels_are_those_in_the_code() {
    let mut names = BTreeSet::new();
    let mut labels = BTreeSet::new();
    for file in CODE {
        for (before, text, after) in literals(&read(file)) {
            if text.starts_with("kiln_") {
                names.insert(text.to_owned());
            } else if (before, after) == (Some('('), Some(',')) {
                labels.insert(text.to_owned());
            }
        }
    }
    let table = table(&read(DOCUMENT));
    let documented: BTreeSet<_> = table.iter().map(|(name, ..)| name.clone()).collect();
    assert_eq!(names, documented);
    let mut documented: BTreeSet<_> = table
        .into_iter()
        .flat_map(|(_, labels, _)| labels)
        .collect();
    documented.insert("vm".to_owned());
    assert_eq!(labels, documented);
}
