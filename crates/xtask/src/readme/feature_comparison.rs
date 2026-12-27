//! The README's comparison of features, from the tables of `docs/FEATURES.md`.
//!
//! The section that a feature is in gives its topic, so its place in the file has no other meaning.
//! The README leaves out the tests and the hardware, and lists the features that Kiln has first.

use thiserror::Error;

/// The topics, in the order of the README. Each is a section of `docs/FEATURES.md`.
const TOPICS: &[&str] = &[
    "Snapshots and live fork",
    "Storage",
    "Networking",
    "Security and isolation",
    "Memory",
    "API and SDKs",
    "Command line and console",
    "Devices and I/O",
    "Boot, CPUs and platforms",
    "Observability and debugging",
    "Migration and live upgrade",
    "Releases",
];

/// The start of the first line of each table in `docs/FEATURES.md`.
const HEADER_START: &str = "| Feature |";

/// The start of the second line of each table in `docs/FEATURES.md`.
const SEPARATOR_START: &str = "|---";

/// The first two lines of each table in the README.
const README_HEADER: &str = "| Feature | Kiln | Firecracker | Cloud Hypervisor |\n\
                             |---|:---:|:---:|:---:|\n";

/// The error of a malformed row.
#[derive(Debug, Error)]
pub(crate) enum FeatureError {
    /// A row comes before the first section.
    #[error("the feature {feature:?} is in no section, so it has no topic")]
    MissingTopic {
        /// The first cell of the row.
        feature: String,
    },
    /// A row is in a section that is not a topic.
    #[error(
        "the feature {feature:?} is in the section {topic:?}, which is not one of the topics: {}",
        TOPICS.join("; ")
    )]
    UnknownTopic {
        /// The first cell of the row.
        feature: String,
        /// The heading of the section.
        topic: String,
    },
    /// A row does not have the columns of the header.
    #[error("the row of the feature {feature:?} has {count} cells instead of 6")]
    CellCount {
        /// The first cell of the row.
        feature: String,
        /// The number of its cells.
        count: usize,
    },
    /// The Kiln column holds a status that the document does not define.
    #[error("the feature {feature:?} has the unknown status {status:?}")]
    UnknownStatus {
        /// The first cell of the row.
        feature: String,
        /// The content of the Kiln column.
        status: String,
    },
}

/// A row of `docs/FEATURES.md`.
#[derive(Debug)]
struct Feature<'a> {
    /// The topic, which is one of [`TOPICS`].
    topic: &'a str,
    /// The name, which may contain links.
    name: &'a str,
    /// The support in Firecracker.
    firecracker: &'a str,
    /// The support in Cloud Hypervisor.
    cloud_hypervisor: &'a str,
    /// The support in Kiln.
    kiln: Status<'a>,
}

/// The status of a feature in Kiln, as `docs/FEATURES.md` defines it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status<'a> {
    /// The feature is available, with a qualification that may be empty.
    Works(&'a str),
    /// The feature is incomplete.
    Partial,
    /// The feature has no code yet.
    Planned,
    /// The feature will be built only on request.
    Deferred,
    /// The feature waits for a condition outside the code.
    Written,
    /// The feature may never be built.
    CutProposed,
}

/// Returns the README's tables for the content of `docs/FEATURES.md`, one for each topic.
pub(crate) fn tables(document: &str) -> Result<String, FeatureError> {
    let features = parse(document)?;
    let mut tables = String::new();
    for topic in TOPICS {
        let (available, others): (Vec<_>, Vec<_>) = features
            .iter()
            .filter(|feature| feature.topic == *topic)
            .partition(|feature| matches!(feature.kiln, Status::Works(_)));
        tables.extend(["### ", topic, "\n\n", README_HEADER]);
        tables.extend(available.into_iter().chain(others).map(Feature::to_row));
        tables.push('\n');
    }
    Ok(tables)
}

/// Returns the features of `docs/FEATURES.md`, in the order of the document.
fn parse(document: &str) -> Result<Vec<Feature<'_>>, FeatureError> {
    let mut section = None;
    let mut features = Vec::new();
    for line in document.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            section = Some(heading.trim());
        } else if line.starts_with('|')
            && !line.starts_with(HEADER_START)
            && !line.starts_with(SEPARATOR_START)
        {
            features.push(Feature::parse(line, section)?);
        }
    }
    Ok(features)
}

impl<'a> Feature<'a> {
    /// Parses a row in the section with this heading.
    fn parse(row: &'a str, section: Option<&'a str>) -> Result<Self, FeatureError> {
        let row = row.trim_end();
        let row = row.strip_prefix('|').unwrap_or(row);
        let row = row.strip_suffix('|').unwrap_or(row);
        let cells: Vec<_> = row.split('|').map(str::trim).collect();
        let feature = || cells.first().copied().unwrap_or_default().to_owned();

        let topic = section.ok_or_else(|| FeatureError::MissingTopic { feature: feature() })?;
        if !TOPICS.contains(&topic) {
            return Err(FeatureError::UnknownTopic {
                feature: feature(),
                topic: topic.to_owned(),
            });
        }
        let [name, firecracker, cloud_hypervisor, kiln, _tests, _hardware] = cells[..] else {
            return Err(FeatureError::CellCount {
                feature: feature(),
                count: cells.len(),
            });
        };
        let kiln = Status::parse(kiln).ok_or_else(|| FeatureError::UnknownStatus {
            feature: feature(),
            status: kiln.to_owned(),
        })?;
        Ok(Self {
            topic,
            name,
            firecracker,
            cloud_hypervisor,
            kiln,
        })
    }

    /// Returns the README's row.
    fn to_row(&self) -> String {
        let row = format!(
            "| {} | {} | {} | {} |\n",
            self.name,
            self.kiln.to_cell(),
            support_cell(self.firecracker),
            support_cell(self.cloud_hypervisor)
        );
        with_links_from_the_root(&row)
    }
}

impl<'a> Status<'a> {
    /// Parses the Kiln column.
    fn parse(cell: &'a str) -> Option<Self> {
        let (status, detail) = cell.split_once(',').unwrap_or((cell, ""));
        let detail = detail.trim();
        match (status, detail.is_empty()) {
            ("works", _) => Some(Self::Works(detail)),
            ("planned", true) => Some(Self::Planned),
            ("written", false) => Some(Self::Written),
            ("partial", true) => Some(Self::Partial),
            ("deferred", true) => Some(Self::Deferred),
            ("cut proposed", true) => Some(Self::CutProposed),
            _ => None,
        }
    }

    /// Returns the README's cell.
    fn to_cell(self) -> String {
        match self {
            Self::Works("") => "✓".to_owned(),
            Self::Works(detail) => format!("✓ ({detail})"),
            Self::Partial => "partial".to_owned(),
            Self::Planned => "planned".to_owned(),
            Self::Deferred => "on&nbsp;request".to_owned(),
            Self::Written => "pending".to_owned(),
            Self::CutProposed => "—".to_owned(),
        }
    }
}

/// Returns the README's cell for the support in another VMM.
fn support_cell(support: &str) -> &str {
    if support == "yes" {
        "✓"
    } else if support.starts_with("no") {
        "—"
    } else {
        support
    }
}

/// Rewrites links that are relative to `docs/` so that they are relative to the workspace root.
fn with_links_from_the_root(row: &str) -> String {
    let mut parts = row.split("](");
    let mut rewritten = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let target = part.split(')').next().unwrap_or_default();
        let directory = if target.contains("://") { "" } else { "docs/" };
        rewritten.push_str("](");
        rewritten.push_str(directory);
        rewritten.push_str(part);
    }
    rewritten
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a document with one section.
    fn section(topic: &str, rows: &str) -> String {
        format!(
            "# Features\n\nText.\n\n## {topic}\n\n\
             | Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |\n\
             |---|---|---|---|---|---|\n{rows}"
        )
    }

    /// Returns the README's rows for these rows of the document.
    fn readme_rows(rows: &str) -> Vec<String> {
        let tables = tables(&section("Storage", rows)).unwrap();
        let rows = tables.lines().filter(|line| line.starts_with("| "));
        let rows = rows.filter(|line| !line.starts_with(HEADER_START));
        rows.map(str::to_owned).collect()
    }

    #[test]
    fn available_features_come_first_and_keep_their_order() {
        let rows = "| A | no | yes | deferred | | |\n\
                    | B | no (#1) | with `x` | works | Linux | Intel |\n\
                    | C | yes | no; paused | works, in Go | | any |\n";
        let expected = [
            "| B | ✓ | — | with `x` |",
            "| C | ✓ (in Go) | ✓ | — |",
            "| A | on&nbsp;request | — | ✓ |",
        ];
        assert_eq!(readme_rows(rows), expected);
    }

    #[test]
    fn topics_have_the_order_of_the_readme() {
        let mut document = section("Releases", "| A | no | no | works | | |\n");
        document.push_str("\n## Memory\n\n| B | no | no | works | | |\n");
        let tables = tables(&document).unwrap();
        let headings: Vec<_> = tables
            .lines()
            .filter_map(|line| line.strip_prefix("### "))
            .collect();
        assert_eq!(headings, TOPICS);
        assert!(tables.find("| B |").unwrap() < tables.find("| A |").unwrap());
    }

    #[test]
    fn every_status_has_a_cell() {
        for (status, cell) in [
            ("works", "✓"),
            ("works, in Go", "✓ (in Go)"),
            ("partial", "partial"),
            ("planned", "planned"),
            ("deferred", "on&nbsp;request"),
            ("written, awaiting a repository", "pending"),
            ("cut proposed", "—"),
        ] {
            assert_eq!(Status::parse(status).unwrap().to_cell(), cell);
        }
    }

    #[test]
    fn relative_links_lead_into_docs() {
        let rows = "| [A](a.md#b) and [B](https://b.example) | no | no | works | | |\n";
        let expected = ["| [A](docs/a.md#b) and [B](https://b.example) | ✓ | — | — |"];
        assert_eq!(readme_rows(rows), expected);
    }

    #[test]
    fn row_before_the_first_section_is_refused() {
        let error = tables("| Disks | no | no | works | | |\n").unwrap_err();
        assert!(matches!(error, FeatureError::MissingTopic { .. }));
        assert!(error.to_string().contains("\"Disks\""));
    }

    #[test]
    fn row_in_an_unknown_section_is_refused() {
        let error = tables(&section("Storge", "| Disks | no | no | works | | |\n")).unwrap_err();
        assert!(matches!(error, FeatureError::UnknownTopic { .. }));
        let message = error.to_string();
        assert!(message.contains("\"Disks\"") && message.contains("\"Storge\""));
    }

    #[test]
    fn malformed_rows_are_refused() {
        let parse = |row: &str| tables(&section("Storage", row)).unwrap_err();
        let error = parse("| Disks | no | no | works | |\n");
        assert!(matches!(error, FeatureError::CellCount { count: 5, .. }));
        for status in ["yes", "planned, 1.1", "", "deferred, 1.1"] {
            let error = parse(&format!("| Disks | no | no | {status} | | |\n"));
            assert!(matches!(error, FeatureError::UnknownStatus { .. }));
            assert!(error.to_string().contains("\"Disks\""));
        }
    }
}
