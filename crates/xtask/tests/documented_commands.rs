//! Checks that each command in the guides exists, with its long options. `docs/commands.md`, which
//! is generated from the program, is the reference.
#![expect(clippy::panic, reason = "a test fails by panicking")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// The options of every command.
const GLOBAL_OPTIONS: [&str; 4] = ["--help", "--log", "--log-format", "--version"];

/// Returns the content of a file of the repository.
fn read(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(file);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Returns the README, and the documents in `docs` and `docs/sdk`, except for the reference itself.
fn guides() -> Vec<String> {
    let mut guides = vec!["README.md".to_owned()];
    for directory in ["docs", "docs/sdk"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(directory);
        let entries = fs::read_dir(&path).unwrap_or_else(|error| panic!("{directory}: {error}"));
        for entry in entries {
            let name = entry.map(|entry| entry.file_name());
            let name = name.unwrap_or_else(|error| panic!("{directory}: {error}"));
            let guide = format!("{directory}/{}", name.display());
            let is_markdown = Path::new(&guide).extension() == Some("md".as_ref());
            if is_markdown && guide != "docs/commands.md" {
                guides.push(guide);
            }
        }
    }
    guides
}

/// Returns the long options in a text, without their values.
fn long_options(text: &str) -> BTreeSet<&str> {
    let is_end = |character: char| !character.is_ascii_alphanumeric() && character != '-';
    let words = text.split(is_end);
    let options = words.filter(|word| word.starts_with("--") && word.len() > 2);
    options.collect()
}

/// Returns the options of each command, such as `snapshot create`.
fn reference(document: &str) -> BTreeMap<&str, BTreeSet<&str>> {
    let sections = document.split("\n## kiln ").skip(1);
    let sections = sections.filter_map(|section| section.split_once('\n'));
    sections
        .map(|(command, text)| (command.trim(), long_options(text)))
        .collect()
}

/// Returns the code in a document: the lines of its blocks, and the code in its text.
fn code(document: &str) -> Vec<String> {
    let document = document.replace("\\\n", " ");
    let mut code = Vec::new();
    for (index, part) in document.split("```").enumerate() {
        if index % 2 == 1 {
            code.extend(part.lines().skip(1).map(str::to_owned));
        } else {
            let spans = part.split('`').skip(1).step_by(2);
            code.extend(spans.map(|span| span.replace('\n', " ")));
        }
    }
    code
}

/// Returns the arguments of each call of `kiln` in a line, without those of a program in a guest.
fn calls(line: &str) -> Vec<Vec<&str>> {
    let commands = line.split(['|', ';', '&', '(', ')', '#']);
    let calls = commands.filter_map(|command| {
        let mut words = command.split_whitespace();
        words.find(|word| matches!(*word, "kiln" | "/usr/bin/kiln" | "ExecStart=/usr/bin/kiln"))?;
        Some(words.take_while(|word| *word != "--").collect())
    });
    calls.collect()
}

#[test]
fn the_guides_use_existing_commands_and_options() {
    let document = read("docs/commands.md");
    let reference = reference(&document);
    let mut count = 0_usize;
    for guide in guides() {
        for line in code(&read(&guide)) {
            for arguments in calls(&line) {
                // The line can also name the program, the package or a directory.
                let is_command = |word: &&str| word.chars().all(|c| c.is_ascii_lowercase());
                let Some(name) = arguments.first().copied().filter(is_command) else {
                    continue;
                };
                let long = arguments.get(1).map(|second| format!("{name} {second}"));
                let options = long.and_then(|long| reference.get(&*long));
                let options = options.or_else(|| reference.get(name));
                let options = options.unwrap_or_else(|| panic!("{guide}: no command in `{line}`"));
                for option in arguments.iter().filter(|word| word.starts_with("--")) {
                    let option = option.split('=').next().unwrap_or(option);
                    let exists = options.contains(option) || GLOBAL_OPTIONS.contains(&option);
                    assert!(exists, "{guide}: no option {option} in `{line}`");
                }
                count += 1;
            }
        }
    }
    assert!(count > 100, "the guides contain only {count} commands");
}
