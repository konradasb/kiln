//! Writes the documentation of the SDKs in `docs/sdk`.
//!
//! Each SDK has a program that generates its reference from the code. The guide is written by hand,
//! except for its code, which comes from programs that the tests run with real guests. See decision
//! 0184.

mod guide;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use thiserror::Error;

pub(crate) use self::guide::GuideError;
use crate::check;
use crate::node_package::{self, ToolsError};
use crate::process::{self, ProcessError};

/// The guide, relative to the workspace root.
const GUIDE: &str = "docs/sdk/README.md";

/// The error of the task.
#[derive(Debug, Error)]
pub(crate) enum DocumentationError {
    /// A generator failed, and has printed the reason.
    #[error(transparent)]
    Process(#[from] ProcessError),
    /// The tools of the TypeScript package could not be installed.
    #[error(transparent)]
    Tools(#[from] ToolsError),
    /// The guide refers to code that does not exist.
    #[error(transparent)]
    Guide(#[from] GuideError),
    /// A file could not be read or written.
    #[error("{}: {source}", path.display())]
    File {
        /// The file.
        path: PathBuf,
        /// The error of the operating system.
        source: io::Error,
    },
}

/// Writes the references and the code of the guide.
pub(crate) fn write() -> Result<(), DocumentationError> {
    process::run(Command::new("go").args(["-C", "sdk/go", "run", "./internal/reference"]))?;
    process::run(check::uv().args(["python", "document.py"]))?;
    node_package::install_reference_tools()?;
    process::run(Command::new("npm").args([
        "--prefix",
        node_package::PACKAGE_DIRECTORY,
        "run",
        "--silent",
        "reference",
    ]))?;

    let page = read(GUIDE)?;
    let path = process::workspace_root().join(GUIDE);
    fs::write(&path, guide::fill(&page, read)?)
        .map_err(|source| DocumentationError::File { path, source })
}

/// Reads a file of the repository.
fn read(name: &str) -> Result<String, DocumentationError> {
    let path = process::workspace_root().join(name);
    fs::read_to_string(&path).map_err(|source| DocumentationError::File { path, source })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_of_the_guide_is_up_to_date() {
        let page = read(GUIDE).unwrap();
        let expected = guide::fill(&page, read).unwrap();
        assert!(
            page == expected,
            "{GUIDE} is out of date: run cargo xtask generate-sdk-reference"
        );
    }
}
