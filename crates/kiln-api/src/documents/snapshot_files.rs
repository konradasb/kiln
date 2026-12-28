//! Open files in place of the files of the snapshots in a request.
//!
//! The process of a VM often has no permission to read a snapshot, for example in a jail. The
//! client can then open each file itself. The request names the files by the paths that they
//! replace, so it needs no other description of the snapshots.

use std::path::Path;

use kiln_error_codes::ErrorCode;
use kiln_snapshot::{CHANGED_PAGES_FILE, MEMORY_FILE, STATE_FILE, SavedDisk, WORKING_SET_FILE};
use kiln_spec::descriptor_in;

use super::SavedVm;
use crate::Problem;
use crate::forks::pointer_step;

impl SavedVm {
    /// Checks that each entry of `files` replaces a file of one of the snapshots by an open file.
    /// A misspelled path would otherwise have no effect.
    pub(crate) fn check_replaced_files(&self) -> Result<(), Box<Problem>> {
        for (path, file) in &self.files {
            let problem = if !self.has_file(path) {
                "is not the path of a file in `path` or `parents`, such as `state`, `memory`, \
                 `changed-pages`, `working-set` or `disk-ID`"
            } else if descriptor_in(file).is_none() {
                "needs an open file as its value, such as `/dev/fd/5`"
            } else {
                continue;
            };
            let detail = format!("`{}` {problem}", path.display());
            let pointer = pointer_step(&path.to_string_lossy());
            return Err(Box::new(Problem {
                pointer: Some(format!("/snapshot/files/{pointer}")),
                ..Problem::new(ErrorCode::InvalidValue, detail)
            }));
        }
        Ok(())
    }

    /// Returns whether a path is that of a possible file in one of the snapshot directories.
    fn has_file(&self, path: &Path) -> bool {
        let name = path.file_name().and_then(|name| name.to_str());
        let directory = path.parent();
        name.is_some_and(is_file_of_snapshot)
            && [&self.path]
                .into_iter()
                .chain(&self.parents)
                .any(|snapshot| directory == Some(snapshot))
    }
}

/// Returns whether a snapshot can contain a file with this name.
fn is_file_of_snapshot(name: &str) -> bool {
    [
        STATE_FILE,
        MEMORY_FILE,
        CHANGED_PAGES_FILE,
        WORKING_SET_FILE,
    ]
    .contains(&name)
        || SavedDisk::is_file_name(name)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Checks a request with this entry in `files`. Returns the pointer of the problem, if any.
    fn check(path: &str, file: &str) -> Result<(), String> {
        let request = json!({
            "path": "/snapshots/2", "parents": ["/snapshots/1"], "files": { path: file },
        });
        let saved: SavedVm = serde_json::from_value(request).unwrap();
        saved.check_replaced_files().map_err(|problem| {
            assert_eq!(problem.code, ErrorCode::InvalidValue.to_string());
            problem.pointer.unwrap()
        })
    }

    #[test]
    fn only_files_of_the_snapshots_can_be_replaced() {
        for path in [
            "/snapshots/2/state",
            "/snapshots/2/memory",
            "/snapshots/1/changed-pages",
            "/snapshots/1/working-set",
            "/snapshots/1/disk-root",
        ] {
            assert_eq!(check(path, "/dev/fd/5"), Ok(()), "{path}");
        }
        for (path, step) in [
            ("/snapshots/3/state", "~1snapshots~13~1state"),
            ("/snapshots/2/disk-", "~1snapshots~12~1disk-"),
            ("/snapshots/2/States", "~1snapshots~12~1States"),
            ("/snapshots/2/../2/state", "~1snapshots~12~1..~12~1state"),
            ("/snapshots/2", "~1snapshots~12"),
            ("state", "state"),
            ("/", "~1"),
            ("", ""),
        ] {
            let expected = format!("/snapshot/files/{step}");
            assert_eq!(check(path, "/dev/fd/5"), Err(expected));
        }
        for file in ["/snapshots/2/memory", "/dev/fd/5/state", "/dev/fd/05", "5"] {
            let expected = "/snapshot/files/~1snapshots~12~1state";
            assert_eq!(check("/snapshots/2/state", file), Err(expected.to_owned()));
        }
    }
}
