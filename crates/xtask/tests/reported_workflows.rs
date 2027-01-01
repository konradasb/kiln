//! `report-failures.yaml` names all workflows that run without a pull request. GitHub ignores an
//! unknown name in this list, so a failure of a renamed or new workflow would not be reported.

use std::fs;
use std::path::Path;

/// The workflow that reports the failures of the others.
const REPORT: &str = "Report failures";

/// A maintainer starts this workflow with a tag, and watches it.
const RELEASE: &str = "Release";

/// Returns the rest of the first line that starts with this text, without leading spaces.
fn value<'text>(document: &'text str, start: &str) -> Option<&'text str> {
    let mut lines = document.lines().map(str::trim_start);
    lines.find_map(|line| line.strip_prefix(start))
}

#[test]
fn failures_of_all_workflows_are_reported() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
    let documents: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    let name = |document| value(document, "name: ").unwrap();
    let report = documents.iter().find(|document| name(document) == REPORT);
    let reported = value(report.unwrap(), "workflows: [").unwrap();
    let mut reported: Vec<_> = reported.trim_end_matches(']').split(", ").collect();
    let mut existing: Vec<_> = documents.iter().map(|document| name(document)).collect();
    existing.retain(|name| ![REPORT, RELEASE].contains(name));
    reported.sort_unstable();
    existing.sort_unstable();
    assert_eq!(reported, existing);
}
