//! Checks the Grafana dashboard and the alert rules in `docs/monitoring` against the metrics that
//! Kiln exports. A query with a wrong name is not an error in Prometheus: its result is empty, so a
//! graph would stay empty and an alert would never fire.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod alert_rules;
mod dashboard;
mod metrics;
mod promql;

use std::fs;
use std::path::Path;

use metrics::Metrics;
use promql::problems;

/// The documents with examples of queries.
const DOCUMENTS: [&str; 2] = ["docs/metrics.md", "docs/monitoring.md"];

/// Returns the content of a file of the repository.
fn read(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(file);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Returns the names in the templates of a text, such as `vm` in `{{vm}}`.
fn labels_in_templates(text: &str) -> Vec<&str> {
    let templates = text.split("{{").skip(1);
    let templates = templates.map(|rest| rest.split_once("}}").unwrap().0.trim());
    templates.collect()
}

#[test]
fn every_documented_query_uses_known_metrics() {
    let metrics = Metrics::documented();
    for file in DOCUMENTS {
        let document = read(file);
        for block in document.split("```promql\n").skip(1) {
            let block = block.split_once("```").unwrap().0;
            for query in block.lines().filter(|line| !line.starts_with('#')) {
                assert_eq!(problems(query, &[], &metrics), [""; 0], "{file}: {query}");
            }
        }
    }
}
