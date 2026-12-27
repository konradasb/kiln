//! Open files that arrive with a request.
//!
//! A confined VM process cannot open files, so that a guest that compromises it cannot either.
//! Clients open the files and send them with the request.

use std::os::fd::OwnedFd;

use kiln_error_codes::ErrorCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Problem;

/// A file sent with the request, by `SCM_RIGHTS` on the Unix socket.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PassedFile {
    /// The index of the file among those sent, starting at 0.
    pub fd: usize,
}

/// The files that arrived with a request. Each file can be taken once.
pub(crate) struct PassedFiles(Vec<Option<OwnedFd>>);

impl PassedFiles {
    /// Wraps the received files.
    pub(crate) fn new(files: Vec<OwnedFd>) -> Self {
        Self(files.into_iter().map(Some).collect())
    }

    /// Takes the file that the request refers to at `pointer`.
    pub(crate) fn take(
        &mut self,
        file: PassedFile,
        pointer: &str,
    ) -> Result<OwnedFd, Box<Problem>> {
        let count = self.0.len();
        self.0
            .get_mut(file.fd)
            .and_then(Option::take)
            .ok_or_else(|| {
                let detail = format!(
                    "there is no unused open file at position {}; the request arrived with {count} \
                     open files",
                    file.fd
                );
                let fix = "send the open files with the first bytes of the request, as an SDK \
                           or the program `kiln` does";
                let problem = Problem::new(ErrorCode::InvalidValue, detail);
                Box::new(Problem {
                    pointer: Some(pointer.to_owned()),
                    ..problem.with_fix(Some(fix.to_owned()))
                })
            })
    }
}
