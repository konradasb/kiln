//! Merging of several metrics documents into one.
//!
//! The format requires that all samples of a metric are in one place, after a single description.
//! Documents can therefore not be concatenated.
//!
//! A guest may have compromised the process that wrote a document. Such a document must neither
//! change the samples of other VMs nor make the merged document invalid, because Prometheus would
//! then lose the metrics of all VMs. Invalid lines are therefore left out, and the type and the
//! description of a metric come from a [list](known) where possible.

mod known;
mod line;

use std::collections::{HashMap, HashSet};

use line::{Kind, Series};

/// The maximum number of samples of a VM. A VM with 255 vCPUs, the maximum, has about 23,000.
/// Further samples are left out, because a monitoring system stores each one as a time series.
const MAX_SAMPLES: usize = 1 << 16;

/// The maximum length of a line in bytes. Kiln writes only names and numbers, so its lines are much
/// shorter.
const MAX_LINE_LENGTH: usize = 1024;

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
    /// The description, from this version of Kiln or from the first document that has one.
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

/// The metric that the following samples of a document belong to.
struct CurrentFamily<'text> {
    /// The name.
    name: &'text str,
    /// The type.
    kind: Kind,
    /// The description.
    description: Option<&'text str>,
    /// The index in the merged metrics, once the document has a valid sample.
    index: Option<usize>,
}

/// Merges documents, possibly from different versions of Kiln.
///
/// Lines that Kiln would not write are left out, as are samples of other VMs than that of the
/// document, further samples of a time series, and samples of a VM beyond the first 65,536.
///
/// This version of Kiln determines the types and descriptions of the metrics that it knows. Samples
/// of a document that declares another type are left out. For a metric of another version, the
/// first description is used. If its types differ, the metric has the type `untyped`, which permits
/// the samples of all documents.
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
        let mut samples_left = document.vm.map_or(usize::MAX, |_| MAX_SAMPLES);
        let lines = document.text.lines();
        for line in lines.filter(|line| line.len() <= MAX_LINE_LENGTH) {
            if samples_left == 0 {
                return;
            }
            if line.starts_with("# HELP ") {
                description = line::description(line);
                current = None;
            } else if line.starts_with("# TYPE ") {
                current = CurrentFamily::declared_by(line, description);
            } else if let Some(family) = &mut current
                && let Some(series) = Series::of_sample(line, family.name, family.kind)
                && document.vm.is_none_or(|vm| series.label("vm") == Some(vm))
                && self.series.insert(series)
            {
                let index = family.index.unwrap_or_else(|| self.declare(family));
                family.index = Some(index);
                if let Some(family) = self.families.get_mut(index) {
                    family.samples.push(line);
                }
                samples_left = samples_left.saturating_sub(1);
            }
        }
    }

    /// Adds a metric, or compares it with that of an earlier document. Returns its index.
    fn declare(&mut self, new: &CurrentFamily<'text>) -> usize {
        let index = *self.indices.entry(new.name).or_insert(self.families.len());
        if let Some(family) = self.families.get_mut(index) {
            family.kind = family.kind.filter(|earlier| *earlier == new.kind);
            family.description = family.description.or(new.description);
        } else {
            self.families.push(MergedFamily {
                name: new.name,
                description: new.description,
                kind: Some(new.kind),
                samples: Vec::new(),
            });
        }
        index
    }
}

impl<'text> CurrentFamily<'text> {
    /// Returns the metric whose type is in this line. `description` is the name and the text of the
    /// previous description. Returns `None` if the line is invalid, or if the metric has another
    /// type in this version of Kiln.
    fn declared_by(line: &'text str, description: Option<(&str, &'text str)>) -> Option<Self> {
        let (name, kind) = line::kind(line)?;
        let description = match known::find(name) {
            Some((known, _)) if known != kind => return None,
            Some((_, text)) => Some(text),
            None => description
                .filter(|(described, _)| *described == name)
                .map(|(_, text)| text),
        };
        Some(Self {
            name,
            kind,
            description,
            index: None,
        })
    }
}

impl MergedFamily<'_> {
    /// Writes the metric.
    fn write(&self, text: &mut String) {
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

    /// Merges the documents of two VMs, each with its name, in both orders.
    fn merge_documents(documents: [(&str, &str); 2]) -> [String; 2] {
        let [first, second] = documents.map(|(vm, text)| Document { text, vm: Some(vm) });
        [merge([first, second]), merge([second, first])]
    }

    /// Merges a document of the VM `bad` with that of the VM `web`, in both orders.
    fn merge_with_web(hostile: &str) -> [String; 2] {
        merge_documents([("bad", hostile), ("web", &document("web", true))])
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
    fn a_wrong_type_of_an_unknown_metric_removes_no_samples_of_others() {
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

    /// The type of a metric determines the functions that a monitoring system applies to it.
    #[test]
    fn a_document_does_not_change_known_metrics_of_others() {
        let mut document = Exposition::default();
        let mut reboots = document.counter("kiln_vm_reboots_total", "Reboots of the guest.");
        reboots.sample(&[("vm", "web")], 2_u64);
        let web = document.into_text();
        for hostile in [
            "# TYPE kiln_vm_reboots_total gauge\nkiln_vm_reboots_total{vm=\"bad\"} 1\n",
            "# TYPE kiln_vm_reboots_total histogram\nkiln_vm_reboots_total_sum{vm=\"bad\"} 1\n",
        ] {
            for merged in merge_documents([("bad", hostile), ("web", &web)]) {
                assert_eq!(merged, web);
            }
        }
        // Another description has no effect, nor does a missing one.
        for description in ["# HELP kiln_vm_reboots_total Other.\n", ""] {
            let sample = "kiln_vm_reboots_total{vm=\"bad\"} 1\n";
            let hostile = format!("{description}# TYPE kiln_vm_reboots_total counter\n{sample}");
            for merged in merge_documents([("bad", &hostile), ("web", &web)]) {
                assert_eq!(merged.replace(sample, ""), web);
                assert!(merged.contains(sample));
            }
        }
    }

    #[test]
    fn a_metric_without_samples_has_no_effect() {
        let web = document("web", true);
        let hostile = "# HELP kiln_memory_bytes Other.\n# TYPE kiln_memory_bytes counter\n";
        for merged in merge_with_web(hostile) {
            assert_eq!(merged, web);
        }
    }

    #[test]
    fn a_vm_has_a_limited_number_of_samples() {
        let mut text = "# TYPE kiln_new gauge\n".to_owned();
        for number in 0..=MAX_SAMPLES {
            writeln!(text, "kiln_new{{vm=\"bad\",x=\"{number}\"}} 1").unwrap();
        }
        let web = document("web", true);
        for merged in merge_with_web(&text) {
            assert_eq!(merged.matches("vm=\"bad\"").count(), MAX_SAMPLES);
            assert_eq!(
                merged.matches("vm=\"web\"").count(),
                web.matches("vm=").count()
            );
        }
        // A gateway returns the metrics of several VMs.
        let text = &*text;
        assert_eq!(merge([Document { text, vm: None }]), text);
    }

    #[test]
    fn a_long_line_is_left_out() {
        let sample = |length: usize| {
            let (start, end) = ("kiln_new{vm=\"bad\",x=\"", "\"} 1");
            let value = "x".repeat(length - start.len() - end.len());
            format!("{start}{value}{end}\n")
        };
        let header = "# TYPE kiln_new gauge\n";
        let (longest, too_long) = (sample(MAX_LINE_LENGTH), sample(MAX_LINE_LENGTH + 1));
        let text = &*format!("{header}{too_long}{longest}");
        let vm = Some("bad");
        assert_eq!(merge([Document { text, vm }]), header.to_owned() + &longest);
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
