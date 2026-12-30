//! Merging of several metrics documents into one.
//!
//! The format requires that all samples of a metric are in one place, after a single description.
//! Documents can therefore not be concatenated.

use std::collections::HashMap;

/// The prefixes of header lines. The name of the metric follows.
const HEADERS: [&str; 2] = ["# HELP ", "# TYPE "];

/// A metric with the samples of all documents.
struct MergedFamily<'text> {
    /// The header lines, from the first document that contains the metric.
    header: Vec<&'text str>,
    /// The index of this document.
    origin: usize,
    /// The samples of all documents.
    samples: Vec<&'text str>,
}

/// Merges documents that were written by [`Exposition`](crate::Exposition), possibly by different
/// versions of Kiln. If the descriptions of a metric differ, the first one is used.
#[must_use]
pub fn merge<'text>(documents: impl IntoIterator<Item = &'text str>) -> String {
    let mut families: Vec<MergedFamily<'text>> = Vec::new();
    // A linear search would take minutes for the largest document that a process can send.
    let mut indices: HashMap<&'text str, usize> = HashMap::new();
    for (origin, document) in documents.into_iter().enumerate() {
        let mut current = None;
        for line in document.lines() {
            if let Some(name) = name_in_header(line) {
                let index = *indices.entry(name).or_insert(families.len());
                if index == families.len() {
                    families.push(MergedFamily {
                        header: Vec::new(),
                        origin,
                        samples: Vec::new(),
                    });
                }
                current = Some(index);
            }
            let family = current.and_then(|index| families.get_mut(index));
            // Kiln writes no lines before the first header.
            let Some(family) = family else { continue };
            if !line.starts_with('#') {
                family.samples.push(line);
            } else if family.origin == origin {
                family.header.push(line);
            }
        }
    }
    let lines = families
        .iter()
        .flat_map(|family| family.header.iter().chain(&family.samples));
    lines.flat_map(|line| [*line, "\n"]).collect()
}

/// Returns the name of the metric if the line is a header.
fn name_in_header(line: &str) -> Option<&str> {
    let mut headers = HEADERS.iter();
    let rest = headers.find_map(|header| line.strip_prefix(header))?;
    rest.split(' ').next()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::Exposition;

    /// Returns an example document of a VM.
    fn document(vm: &str, has_disk: bool) -> String {
        let mut document = Exposition::default();
        if has_disk {
            let mut reads = document.counter("reads_total", "Reads.");
            reads.sample(&[("vm", vm), ("disk", "a")], 1_u64);
            reads.sample(&[("vm", vm), ("disk", "b")], 2_u64);
        }
        let mut size = document.gauge("memory_bytes", "Memory.");
        size.sample(&[("vm", vm)], 3_u64);
        document.into_text()
    }

    #[test]
    fn each_name_is_explained_once_and_has_its_numbers_in_one_place() {
        let documents = [
            document("x", false),
            document("y", true),
            document("z", true),
        ];
        let expected = "\
# HELP memory_bytes Memory.
# TYPE memory_bytes gauge
memory_bytes{vm=\"x\"} 3
memory_bytes{vm=\"y\"} 3
memory_bytes{vm=\"z\"} 3
# HELP reads_total Reads.
# TYPE reads_total counter
reads_total{vm=\"y\",disk=\"a\"} 1
reads_total{vm=\"y\",disk=\"b\"} 2
reads_total{vm=\"z\",disk=\"a\"} 1
reads_total{vm=\"z\",disk=\"b\"} 2
";
        assert_eq!(merge(documents.iter().map(String::as_str)), expected);
    }

    #[test]
    fn one_document_stays_as_it_is() {
        let document = document("x", true);
        assert_eq!(merge([&*document]), document);
        assert_eq!(merge([]), "");
    }

    /// The metrics of all VMs would otherwise wait for a process with such a document.
    #[test]
    fn a_document_with_many_names_is_merged_quickly() {
        let mut document = String::new();
        for number in 0..300_000 {
            writeln!(document, "# HELP metric_{number:06} Text.").unwrap();
        }
        let started = Instant::now();
        assert_eq!(merge([&*document]), document);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
