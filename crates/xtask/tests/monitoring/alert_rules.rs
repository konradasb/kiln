//! The checks of the alert rules.
//!
//! The parser accepts only the part of YAML that the file uses, and fails for everything else.

use std::collections::{BTreeMap, BTreeSet};

use crate::metrics::Metrics;
use crate::promql::problems;
use crate::{labels_in_templates, read};

/// The alert rules.
const RULES: &str = "docs/monitoring/kiln-alerts.yaml";

/// The unit tests of the rules.
const RULE_TESTS: &str = "docs/monitoring/kiln-alerts-test.yaml";

/// The document that explains the rules, with a section for each.
const DOCUMENT: &str = "docs/monitoring.md";

/// The lines before the first rule.
const HEADER: [(usize, &str, &str); 3] = [(0, "groups", ""), (4, "name", "kiln"), (4, "rules", "")];

/// The indentation of the fields of a rule, and that of its labels and annotations.
const FIELD_INDENTATION: [usize; 2] = [8, 10];

/// The fields of each rule, in alphabetical order.
const FIELDS: [&str; 7] = [
    "alert",
    "annotations.description",
    "annotations.runbook_url",
    "annotations.summary",
    "expr",
    "for",
    "labels.severity",
];

/// The fields of a rule. The name of a nested field contains that of its parent.
type Rule = BTreeMap<String, String>;

/// Returns the fields of a YAML file, each with its indentation. A list item has the indentation of
/// its first field.
fn fields(file: &str) -> Vec<(usize, String, String)> {
    let mut fields = Vec::new();
    let is_content = |line: &&str| !line.is_empty() && !line.trim_start().starts_with('#');
    let mut lines = file.lines().filter(is_content).peekable();
    while let Some(line) = lines.next() {
        let text = line.trim_start_matches([' ', '-']);
        let indentation = line.len() - text.len();
        let (key, value) = text
            .split_once(':')
            .unwrap_or_else(|| panic!("not a field: {line}"));
        let mut value = value.trim().to_owned();
        if [">-", "|"].contains(&value.as_str()) {
            let is_inside = |line: &&str| line.len() - line.trim_start().len() > indentation;
            let block: Vec<_> = std::iter::from_fn(|| lines.next_if(is_inside)).collect();
            value = block
                .iter()
                .map(|line| line.trim())
                .collect::<Vec<_>>()
                .join(" ");
        } else {
            let is_plain = !value.contains(": ")
                && !value.contains(" #")
                && !value.starts_with(|letter: char| "{}[]\"'&*!|>%@`,?-".contains(letter));
            assert!(is_plain, "the value needs a block: {line}");
        }
        fields.push((indentation, key.to_owned(), value));
    }
    fields
}

/// Returns the rules in the file.
fn rules() -> Vec<Rule> {
    let fields = fields(&read(RULES));
    let (header, fields) = fields.split_at(HEADER.len());
    let header: Vec<_> = header
        .iter()
        .map(|(indentation, key, value)| (*indentation, key.as_str(), value.as_str()))
        .collect();
    assert_eq!(header, HEADER);
    let mut rules: Vec<Rule> = Vec::new();
    let mut parent = String::new();
    for (indentation, key, value) in fields {
        assert!(FIELD_INDENTATION.contains(indentation), "{key}");
        if key == "alert" {
            rules.push(Rule::new());
        }
        if value.is_empty() {
            parent.clone_from(key);
            continue;
        }
        let is_nested = *indentation == FIELD_INDENTATION[1];
        let name = if is_nested {
            format!("{parent}.{key}")
        } else {
            key.clone()
        };
        let previous = rules.last_mut().unwrap().insert(name, value.clone());
        assert_eq!(previous, None, "{key} occurs twice");
    }
    rules
}

#[test]
fn every_rule_is_complete_and_uses_known_metrics() {
    let metrics = Metrics::documented();
    for rule in rules() {
        assert!(rule.keys().eq(FIELDS.iter()), "{rule:?}");
        let name = &rule["alert"];
        assert!(["critical", "warning"].contains(&rule["labels.severity"].as_str()));
        let (number, unit) = rule["for"].split_at(rule["for"].len() - 1);
        assert!(number.parse::<u32>().unwrap() > 0, "{name}");
        assert!(["s", "m", "h"].contains(&unit), "{name}");
        let texts = [
            &rule["annotations.summary"],
            &rule["annotations.description"],
        ];
        let labels: Vec<_> = texts
            .into_iter()
            .flat_map(|text| labels_in_templates(text))
            .filter_map(|template| template.strip_prefix("$labels."))
            .collect();
        assert!(
            labels.contains(&"instance"),
            "{name} does not name the host"
        );
        assert_eq!(
            problems(&rule["expr"], &labels, &metrics),
            [""; 0],
            "{name}"
        );
    }
}

#[test]
fn every_rule_has_a_section_and_a_unit_test() {
    let document = read(DOCUMENT);
    let sections = document.split("\n### ").skip(1);
    let sections: BTreeMap<_, _> = sections
        .filter_map(|section| section.split_once('\n'))
        .filter(|(heading, _)| heading.starts_with("Kiln"))
        .collect();
    let tests = read(RULE_TESTS);
    let tested: BTreeSet<_> = tests
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("- alertname: "))
        .collect();
    let rules = rules();
    let names: BTreeSet<_> = rules.iter().map(|rule| rule["alert"].as_str()).collect();
    assert_eq!(names, sections.keys().copied().collect());
    assert_eq!(names, tested);
    for rule in &rules {
        let name = &rule["alert"];
        let severity = format!("**Severity:** {}.", rule["labels.severity"]);
        // The severity can start a new line.
        let section = sections[name.as_str()].replace('\n', " ");
        assert!(section.contains(&severity), "{name}");
        let anchor = name.to_lowercase();
        let address = format!("https://github.com/konradasb/kiln/blob/main/{DOCUMENT}#{anchor}");
        assert_eq!(rule["annotations.runbook_url"], address);
    }
}
