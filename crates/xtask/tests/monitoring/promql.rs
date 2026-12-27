//! A check of `PromQL` queries against the metrics. It finds unknown names, and is not a complete
//! parser: `promtool` checks the syntax.

use std::collections::BTreeSet;

use crate::metrics::Metrics;

/// The keywords that precede a list of labels.
const LABEL_LISTS: [&str; 6] = [
    "by",
    "without",
    "on",
    "ignoring",
    "group_left",
    "group_right",
];

/// The other keywords.
const KEYWORDS: [&str; 5] = ["and", "or", "unless", "bool", "offset"];

/// The functions that handle the reset of a counter.
const COUNTER_FUNCTIONS: [&str; 2] = ["rate", "increase"];

/// The ends of the names of counters. The buckets and sums of a histogram are counters too.
const COUNTER_SUFFIXES: [&str; 4] = ["_total", "_bucket", "_sum", "_count"];

/// A part of a query. Numbers, durations and variables are omitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Token<'query> {
    /// A name or a keyword.
    Word(&'query str),
    /// A string.
    Text,
    /// Any other character.
    Symbol(char),
}

/// Returns the tokens of a query.
fn tokens(query: &str) -> Vec<Token<'_>> {
    let is_part = |letter: char| letter.is_ascii_alphanumeric() || "_:.".contains(letter);
    let mut tokens = Vec::new();
    let mut rest = query.trim_start();
    while let Some(first) = rest.chars().next() {
        let end = if first == '"' {
            tokens.push(Token::Text);
            let end = rest[1..].find('"').map(|end| end + 2);
            end.unwrap_or_else(|| panic!("a string does not end: {query}"))
        } else if first == '#' {
            rest.find('\n').unwrap_or(rest.len())
        } else if first == '$' || is_part(first) {
            let end = rest[1..].find(|letter| !is_part(letter));
            let end = end.map_or(rest.len(), |end| end + 1);
            if first.is_ascii_alphabetic() || first == '_' {
                tokens.push(Token::Word(&rest[..end]));
            }
            end
        } else {
            tokens.push(Token::Symbol(first));
            first.len_utf8()
        };
        rest = rest[end..].trim_start();
    }
    tokens
}

/// Returns the words up to a closing bracket.
fn words_until<'query>(tokens: &[Token<'query>], end: char) -> Vec<&'query str> {
    let tokens = tokens.iter();
    tokens
        .take_while(|token| **token != Token::Symbol(end))
        .filter_map(|token| match token {
            Token::Word(word) => Some(*word),
            Token::Text | Token::Symbol(_) => None,
        })
        .collect()
}

/// Returns the names of all metrics in a query, and the labels that belong to no particular metric.
fn names<'query>(tokens: &[Token<'query>]) -> (Vec<(usize, &'query str)>, Vec<&'query str>) {
    let (mut metrics, mut labels) = (Vec::new(), Vec::new());
    let mut brackets = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let next = tokens.get(index + 1);
        match token {
            Token::Symbol(bracket @ ('{' | '(')) => {
                let before = index.checked_sub(1).map(|index| tokens[index]);
                let is_list =
                    matches!(before, Some(Token::Word(word)) if LABEL_LISTS.contains(&word));
                if is_list {
                    labels.extend(words_until(&tokens[index..], ')'));
                }
                brackets.push(*bracket == '{' || is_list);
            }
            Token::Symbol('}' | ')') => {
                brackets.pop();
            }
            Token::Word(word) if !brackets.contains(&true) => {
                let is_function = next == Some(&Token::Symbol('('));
                let is_aggregation =
                    matches!(next, Some(Token::Word(next)) if ["by", "without"].contains(next));
                let is_keyword = LABEL_LISTS.contains(word) || KEYWORDS.contains(word);
                if !is_function && !is_aggregation && !is_keyword {
                    metrics.push((index, *word));
                }
            }
            Token::Word(_) | Token::Text | Token::Symbol(_) => {}
        }
    }
    (metrics, labels)
}

/// Returns the problems of a query. `used_labels` are labels of the result that a legend or a text
/// mentions.
pub(crate) fn problems(query: &str, used_labels: &[&str], metrics: &Metrics) -> Vec<String> {
    let tokens = tokens(query);
    let (names, mut labels) = names(&tokens);
    labels.extend(used_labels);
    let mut problems = Vec::new();
    let mut known_labels = BTreeSet::new();
    if names.is_empty() {
        problems.push("no metric".to_owned());
    }
    for (index, name) in names {
        let Some(own_labels) = metrics.labels(name) else {
            problems.push(format!("unknown metric {name}"));
            continue;
        };
        if tokens.get(index + 1) == Some(&Token::Symbol('{')) {
            let selected = words_until(&tokens[index..], '}');
            let selected = selected.iter().skip(1);
            let unknown = selected.filter(|label| !own_labels.contains(**label));
            problems.extend(unknown.map(|label| format!("{name} has no label {label}")));
        }
        let is_counter = COUNTER_SUFFIXES.iter().any(|suffix| name.ends_with(suffix));
        let is_in_function = matches!(
            tokens[..index],
            [.., Token::Word(function), Token::Symbol('(')] if COUNTER_FUNCTIONS.contains(&function)
        );
        if is_counter != is_in_function {
            let need = if is_counter { "needs" } else { "must not have" };
            problems.push(format!("{name} {need} rate() or increase()"));
        }
        known_labels.extend(own_labels);
    }
    let unknown = labels
        .iter()
        .filter(|label| !known_labels.contains(&(**label).to_owned()));
    problems.extend(unknown.map(|label| format!("no metric has the label {label}")));
    problems
}

#[test]
fn unknown_names_are_problems() {
    let metrics = Metrics::documented();
    let check = |query| problems(query, &[], &metrics);
    for query in [
        r#"sum by(instance, vm) (rate(kiln_disk_bytes_total{vm="a", operation=~"re.+"}[5m]))"#,
        r#"kiln_share_server_running == 0 and on(instance, vm) kiln_vm_state{state="x"} == 1"#,
        "topk(10, kiln_vm_vcpus) # words of a comment",
        "increase(kiln_vm_reboots_total[$__range]) > 1.5",
        "histogram_quantile(0.9, sum by(le) (rate(kiln_vcpu_halt_seconds_bucket[1m])))",
    ] {
        assert_eq!(check(query), [""; 0], "{query}");
    }
    for (query, problem) in [
        ("1 + 1", "no metric"),
        ("sum(kiln_vm_cpus)", "unknown metric kiln_vm_cpus"),
        (
            "kiln_vcpu_halt_seconds",
            "unknown metric kiln_vcpu_halt_seconds",
        ),
        (
            r#"kiln_vm_state{status="paused"}"#,
            "kiln_vm_state has no label status",
        ),
        (
            "sum by(disk) (kiln_vm_vcpus)",
            "no metric has the label disk",
        ),
        (
            "rate(sum(kiln_vm_reboots_total)[5m:])",
            "kiln_vm_reboots_total needs rate() or increase()",
        ),
        (
            "rate(kiln_vm_memory_bytes[5m])",
            "kiln_vm_memory_bytes must not have rate() or increase()",
        ),
    ] {
        assert_eq!(check(query), [problem], "{query}");
    }
    let used = problems("kiln_vm_vcpus", &["vm", "share"], &metrics);
    assert_eq!(used, ["no metric has the label share"]);
}
