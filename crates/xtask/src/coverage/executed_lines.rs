//! The executed lines of each source file, from the output of `llvm-cov export`.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// The lines with code of a source file, by their numbers, and whether each was executed.
pub(super) type Lines = BTreeMap<usize, bool>;

/// Reads the executed lines from a text in the format of lcov. Other records, such as the totals of
/// each file, are ignored.
pub(super) fn parse(lcov: &str) -> BTreeMap<PathBuf, Lines> {
    let mut files = BTreeMap::<PathBuf, Lines>::new();
    let mut current = None;
    for record in lcov.lines() {
        if let Some(path) = record.strip_prefix("SF:") {
            current = Some(files.entry(path.into()).or_default());
        } else if let Some(lines) = &mut current
            && let Some((line, is_executed)) = line_record(record)
        {
            lines.insert(line, is_executed);
        }
    }
    files
}

/// Parses a record `DA:LINE,EXECUTIONS`.
fn line_record(record: &str) -> Option<(usize, bool)> {
    let (line, executions) = record.strip_prefix("DA:")?.split_once(',')?;
    Some((line.parse().ok()?, executions != "0"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_belongs_to_the_file_before_it() {
        let lcov = "SF:/kiln/a.rs\nFNF:1\nDA:3,0\nDA:4,18446744073709551615\nLF:2\n\
                    end_of_record\nSF:/kiln/b.rs\nDA:1,7\nend_of_record\n";
        let expected = BTreeMap::from([
            ("/kiln/a.rs".into(), Lines::from([(3, false), (4, true)])),
            ("/kiln/b.rs".into(), Lines::from([(1, true)])),
        ]);
        assert_eq!(parse(lcov), expected);
    }
}
