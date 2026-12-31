//! Merging of several metrics documents into one.
//!
//! The format requires that all samples of a metric are in one place, after a single description.
//! Documents can therefore not be concatenated.
//!
//! A guest may have compromised the process that wrote a document. Such a document must neither
//! change the samples of other VMs nor make the merged document invalid, because Prometheus would
//! then lose the metrics of all VMs. Invalid lines are therefore left out.

mod line;

use std::collections::{HashMap, HashSet};

use line::{Kind, Series};

/// A metrics document to merge.
#[derive(Clone, Copy, Debug)]
pub struct Document<'text> {
    /// The text, which was written by [`Exposition`](crate::Exposition).
    pub text: &'text str,
    /// The only VM whose samples the document may contain, or `None` for all VMs.
    pub vm: Option<&'text str>,
}

/// A metric with the samples of all documents.
struct MergedFamily<'text> {
    /// The name.
    name: &'text str,
    /// The description, from the first document that has one.
    description: Option<&'text str>,
    /// The type, or `None` if the documents disagree.
    kind: Option<Kind>,
    /// The samples of all documents.
    samples: Vec<&'text str>,
}

/// The metrics of all documents.
#[derive(Default)]
struct MergedFamilies<'text> {
    /// The metrics, in the order of their first appearance.
    families: Vec<MergedFamily<'text>>,
    /// The index of each metric. A linear search would take minutes for the largest document that
    /// a process can send.
    indices: HashMap<&'text str, usize>,
    /// The time series that have a sample.
    series: HashSet<Series<'text>>,
}

/// Merges documents, possibly from different versions of Kiln.
///
/// Lines that Kiln would not write are left out, as are samples of other VMs than that of the
/// document and further samples of a time series. If the descriptions of a metric differ, the first
/// one is used. If its types differ, the metric has the type `untyped`, which permits the samples
/// of all documents.
#[must_use]
pub fn merge<'text>(documents: impl IntoIterator<Item = Document<'text>>) -> String {
    let mut merged = MergedFamilies::default();
    for document in documents {
        merged.add(document);
    }
    let mut text = String::new();
    for family in &merged.families {
        family.write(&mut text);
    }
    text
}

impl<'text> MergedFamilies<'text> {
    /// Adds the valid lines of a document.
    fn add(&mut self, document: Document<'text>) {
        let mut description = None;
        let mut current = None;
        for line in document.text.lines() {
            if line.starts_with("# HELP ") {
                description = line::description(line);
                current = None;
            } else if line.starts_with("# TYPE ") {
                current = line::kind(line).map(|(name, kind)| {
                    let description = description.filter(|(described, _)| *described == name);
                    (
                        self.declare(name, kind, description.map(|(_, text)| text)),
                        kind,
                    )
                });
            } else if let Some((index, kind)) = current
                && let Some(family) = self.families.get_mut(index)
                && let Some(series) = Series::of_sample(line, family.name, kind)
                && document.vm.is_none_or(|vm| series.label("vm") == Some(vm))
                && self.series.insert(series)
            {
                family.samples.push(line);
            }
        }
    }

    /// Adds a metric, or compares it with that of an earlier document. Returns its index.
    fn declare(&mut self, name: &'text str, kind: Kind, description: Option<&'text str>) -> usize {
        let index = *self.indices.entry(name).or_insert(self.families.len());
        if let Some(family) = self.families.get_mut(index) {
            family.kind = family.kind.filter(|earlier| *earlier == kind);
            family.description = family.description.or(description);
        } else {
            self.families.push(MergedFamily {
                name,
                description,
                kind: Some(kind),
                samples: Vec::new(),
            });
        }
        index
    }
}

impl MergedFamily<'_> {
    /// Writes the metric, unless it has no samples.
    fn write(&self, text: &mut String) {
        if self.samples.is_empty() {
            return;
        }
        if let Some(description) = self.description {
            text.extend(["# HELP ", self.name, " ", description, "\n"]);
        }
        let kind = self.kind.map_or("untyped", Kind::name);
        text.extend(["# TYPE ", self.name, " ", kind, "\n"]);
        text.extend(self.samples.iter().flat_map(|sample| [sample, "\n"]));
    }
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
            let mut reads = document.counter("kiln_reads_total", "Reads.");
            reads.sample(&[("vm", vm), ("disk", "a")], 1_u64);
            reads.sample(&[("vm", vm), ("disk", "b")], 2_u64);
        }
        let mut size = document.gauge("kiln_memory_bytes", "Memory.");
        size.sample(&[("vm", vm)], 3_u64);
        let mut halts = document.histogram("kiln_halt_seconds", "Halts.");
        let buckets = [(Duration::from_micros(1), 3)];
        halts.sample(&[("vm", vm)], &buckets, 1, Duration::from_millis(2));
        document.into_text()
    }

    /// Merges a document of the VM `bad` with that of the VM `web`, in both orders.
    fn merge_with_web(hostile: &str) -> [String; 2] {
        let web = document("web", true);
        let hostile = Document {
            text: hostile,
            vm: Some("bad"),
        };
        let web = Document {
            text: &web,
            vm: Some("web"),
        };
        [merge([hostile, web]), merge([web, hostile])]
    }

    #[test]
    fn each_name_is_explained_once_and_has_its_numbers_in_one_place() {
        let documents = [
            document("x", false),
            document("y", true),
            document("z", true),
        ];
        let expected = "\
# HELP kiln_memory_bytes Memory.
# TYPE kiln_memory_bytes gauge
kiln_memory_bytes{vm=\"x\"} 3
kiln_memory_bytes{vm=\"y\"} 3
kiln_memory_bytes{vm=\"z\"} 3
# HELP kiln_halt_seconds Halts.
# TYPE kiln_halt_seconds histogram
";
        let documents = documents.iter().map(|text| Document { text, vm: None });
        let merged = merge(documents);
        assert!(merged.starts_with(expected), "{merged}");
        let expected = "\
# HELP kiln_reads_total Reads.
# TYPE kiln_reads_total counter
kiln_reads_total{vm=\"y\",disk=\"a\"} 1
kiln_reads_total{vm=\"y\",disk=\"b\"} 2
kiln_reads_total{vm=\"z\",disk=\"a\"} 1
kiln_reads_total{vm=\"z\",disk=\"b\"} 2
";
        assert!(merged.ends_with(expected), "{merged}");
    }

    #[test]
    fn one_document_stays_as_it_is() {
        let text = &*document("x", true);
        for vm in [None, Some("x")] {
            assert_eq!(merge([Document { text, vm }]), text);
        }
        assert_eq!(merge([]), "");
    }

    #[test]
    fn a_document_cannot_contain_samples_of_another_vm() {
        let web = document("web", true);
        let forged = web.replace(" 3\n", " 0\n") + "kiln_new{vm=\"web\"} 1\n";
        for merged in merge_with_web(&forged) {
            for line in web.lines() {
                assert!(merged.lines().any(|other| other == line), "{merged}");
            }
            assert_eq!(merged.lines().count(), web.lines().count(), "{merged}");
        }
        // The VM of a sample must be known.
        let text = "# TYPE kiln_memory_bytes gauge\nkiln_memory_bytes 1\n";
        let vm = Some("bad");
        assert_eq!(merge([Document { text, vm }]), "");
    }

    #[test]
    fn invalid_lines_are_left_out() {
        let hostile = "\
kiln_memory_bytes{vm=\"bad\"} 1
# HELP kiln_memory_bytes \\t
# TYPE kiln_memory_bytes gauge
kiln_memory_bytes{ garbage
kiln_memory_bytes{vm=\"bad\"} much
kiln_memory_bytes{vm=\"bad\"} 7
kiln_memory_bytes{vm=\"bad\"} 8
other_metric{vm=\"bad\"} 9
# a comment
# TYPE node_load1 gauge
node_load1{vm=\"bad\"} 10
# TYPE kiln_memory_bytes nonsense
kiln_memory_bytes{vm=\"bad\",x=\"\"} 11
";
        let web = document("web", true);
        for merged in merge_with_web(hostile) {
            let sample = "kiln_memory_bytes{vm=\"bad\"} 7";
            let mut lines: Vec<_> = merged.lines().collect();
            let position = lines.iter().position(|line| *line == sample).unwrap();
            assert!(lines[position - 1].contains("kiln_memory_bytes"));
            lines.remove(position);
            lines.sort_unstable();
            let mut expected: Vec<_> = web.lines().collect();
            expected.sort_unstable();
            assert_eq!(lines, expected);
        }
    }

    #[test]
    fn a_wrong_type_removes_no_samples_of_others() {
        let hostile = "\
# TYPE kiln_memory_bytes histogram
kiln_memory_bytes_count{vm=\"bad\"} 1
# TYPE kiln_halt_seconds gauge
kiln_halt_seconds{vm=\"bad\"} 1
";
        let web = document("web", true);
        for merged in merge_with_web(hostile) {
            for line in web.lines().filter(|line| !line.starts_with('#')) {
                assert!(merged.lines().any(|other| other == line), "{merged}");
            }
            for name in ["kiln_memory_bytes", "kiln_halt_seconds"] {
                assert!(merged.contains(&format!("# TYPE {name} untyped\n")));
            }
            assert_eq!(merged.matches("# TYPE ").count(), 3, "{merged}");
        }
    }

    /// The metrics of all VMs would otherwise wait for a process with such a document.
    #[test]
    fn a_document_with_many_names_is_merged_quickly() {
        let mut text = String::new();
        for number in 0..300_000 {
            writeln!(text, "# TYPE kiln_{number:06} gauge\nkiln_{number:06} 1").unwrap();
        }
        let started = Instant::now();
        let text = &*text;
        assert_eq!(merge([Document { text, vm: None }]), text);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
