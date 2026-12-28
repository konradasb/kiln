//! The maximum width of comments in Rust files.
//!
//! `rustfmt` limits only the width of code. Its option for comments is unstable, and would also
//! change comments that are not too wide.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

/// The maximum number of columns, which is also `max_width` in `rustfmt.toml`.
const MAX_WIDTH: usize = 100;

/// The directories with the Rust files, relative to the workspace root.
const DIRECTORIES: [&str; 2] = ["crates", "fuzz"];

/// Returns a line of text for each comment line that is too wide, with its place.
pub(super) fn violations(root: &Path) -> io::Result<String> {
    let mut found = String::new();
    for directory in DIRECTORIES {
        check_directory(root, &root.join(directory), &mut found)?;
    }
    Ok(found)
}

/// Checks the Rust files in a directory and its subdirectories, in the order of their names.
fn check_directory(root: &Path, directory: &Path, found: &mut String) -> io::Result<()> {
    let entries = fs::read_dir(directory)?;
    let mut entries: Vec<_> = entries.collect::<Result<_, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            check_directory(root, &path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let place = path.strip_prefix(root).unwrap_or(&path);
            for (number, width) in wide_comments(&fs::read_to_string(&path)?) {
                // Writes to a string do not fail.
                let _ = writeln!(
                    found,
                    "{}:{number}: the comment has {width} columns instead of at most {MAX_WIDTH}",
                    place.display()
                );
            }
        }
    }
    Ok(())
}

/// Returns the number and the width of each line that contains only a comment and is too wide.
fn wide_comments(source: &str) -> impl Iterator<Item = (usize, usize)> {
    let lines = (1..).zip(source.lines());
    lines.filter_map(|(number, line)| {
        let width = line.chars().count();
        let is_wide = width > MAX_WIDTH && line.trim_start().starts_with("//");
        (is_wide && !is_unbreakable(line)).then_some((number, width))
    })
}

/// Returns whether a comment line cannot be divided: a row of a table, or a line with a URL.
fn is_unbreakable(line: &str) -> bool {
    let text = line.trim_start().trim_start_matches(['/', '!']);
    text.trim_start().starts_with('|') || text.contains("://")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the numbers of the lines that are too wide.
    fn numbers(source: &str) -> Vec<usize> {
        wide_comments(source).map(|(number, _)| number).collect()
    }

    #[test]
    fn all_kinds_of_comments_have_a_maximum_width() {
        for start in ["// ", "/// ", "//! ", "    // "] {
            // The width is a number of characters, not of bytes.
            let widest = format!("{start}{}", "µ".repeat(MAX_WIDTH - start.len()));
            assert_eq!(numbers(&format!("\n{widest}\n{widest}s\n")), [3], "{start}");
        }
    }

    #[test]
    fn code_tables_and_urls_can_be_wider() {
        let text = "word ".repeat(30);
        for line in [
            format!("let text = \"{text}\"; // {text}"),
            format!("/// | {text} |"),
            format!("//! [{text}](https://example.com/)"),
        ] {
            assert!(numbers(&line).is_empty(), "{line}");
        }
    }
}
