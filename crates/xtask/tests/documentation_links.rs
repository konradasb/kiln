//! Checks the links between the Markdown documents of the repository, including links to headings.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Returns the paths of all Markdown documents that Git tracks or does not ignore.
fn documents(root: &Path) -> Vec<PathBuf> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "*.md",
        ])
        .current_dir(root)
        .output()
        .unwrap();
    let paths = String::from_utf8(output.stdout).unwrap();
    let paths = paths.lines().map(|path| root.join(path));
    paths.filter(|path| path.exists()).collect()
}

/// Returns the lines of a document outside its code blocks.
fn prose(document: &str) -> Vec<&str> {
    let mut is_code = false;
    let mut lines = Vec::new();
    for line in document.lines() {
        if line.trim_start().starts_with("```") {
            is_code = !is_code;
        } else if !is_code {
            lines.push(line);
        }
    }
    lines
}

/// Returns the anchors that GitHub gives to the headings of a document, and those in HTML tags.
fn anchors(document: &str) -> BTreeSet<String> {
    let mut anchors = BTreeSet::new();
    let mut tags = BTreeSet::new();
    for line in prose(document) {
        for start in ["<a name=\"", "<a id=\""] {
            let names = line.split(start).skip(1);
            tags.extend(names.filter_map(|rest| Some(rest.split_once('"')?.0.to_owned())));
        }
        let Some((marks, heading)) = line.split_once(' ') else {
            continue;
        };
        if marks.is_empty() || marks.chars().any(|mark| mark != '#') {
            continue;
        }
        let is_kept = |letter: &char| letter.is_alphanumeric() || " -_".contains(*letter);
        let anchor: String = heading.trim().chars().filter(is_kept).collect();
        let anchor = anchor.to_lowercase().replace(' ', "-");
        let repeated = (1..).map(|number| format!("{anchor}-{number}"));
        let mut candidates = std::iter::once(anchor.clone()).chain(repeated);
        anchors.insert(candidates.find(|name| !anchors.contains(name)).unwrap());
    }
    anchors.append(&mut tags);
    anchors
}

/// Returns the targets of the links in a document.
fn targets(document: &str) -> Vec<String> {
    let text = prose(document).join("\n");
    let links = text.split("](").skip(1);
    let targets = links.filter_map(|rest| rest.split_once(')'));
    targets.map(|(target, _)| target.to_owned()).collect()
}

#[test]
fn every_link_leads_to_a_file_and_a_heading() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut broken = Vec::new();
    // Thousands of links lead to the same reference pages.
    let mut known_anchors = BTreeMap::new();
    for path in documents(&root) {
        let document = fs::read_to_string(&path).unwrap();
        for target in targets(&document) {
            if target.contains("://") || target.starts_with("mailto:") {
                continue;
            }
            let (file, anchor) = target.split_once('#').unwrap_or((&target, ""));
            let linked = if file.is_empty() {
                path.clone()
            } else {
                path.parent().unwrap().join(file)
            };
            let mut has_heading = || {
                let is_markdown = linked
                    .extension()
                    .is_some_and(|extension| extension == "md");
                !is_markdown
                    || known_anchors
                        .entry(linked.clone())
                        .or_insert_with(|| anchors(&fs::read_to_string(&linked).unwrap()))
                        .contains(anchor)
            };
            if !linked.exists() || !(anchor.is_empty() || has_heading()) {
                broken.push(format!("{}: {target}", path.display()));
            }
        }
    }
    assert!(broken.is_empty(), "broken links:\n{}", broken.join("\n"));
}

#[test]
fn headings_have_the_anchors_of_github() {
    let document = "# A `b`: c-d, e\n## Same\n## Same\n```\n# code\n```\n#no heading\n\
                    <a name=\"X.y\"></a>\n";
    let expected = ["a-b-c-d-e", "same", "same-1", "X.y"].map(str::to_owned);
    assert_eq!(anchors(document), BTreeSet::from(expected));
}
