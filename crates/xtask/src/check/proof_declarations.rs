//! The declarations of Kani, with which the compiler checks the types of the proofs.
//!
//! The proofs themselves need a container and minutes. Without this check, a change that breaks the
//! compilation of a proof would fail only in CI.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::PathBuf;
use std::process::Command;

use thiserror::Error;

use super::list::TARGET;
use crate::process::{self, ProcessError};

/// The script that compiles a crate with its proofs, relative to the workspace root.
const COMPILER: &str = "lab/proofs/declarations/compile-with-proofs.sh";

/// The attributes, which run in the compiler.
const MACROS: Source = Source {
    path: "lab/proofs/declarations/macros.rs",
    content: include_str!("../../../../lab/proofs/declarations/macros.rs"),
};

/// The functions, which belong to the target.
const FUNCTIONS: Source = Source {
    path: "lab/proofs/declarations/kani.rs",
    content: include_str!("../../../../lab/proofs/declarations/kani.rs"),
};

/// A source file with declarations.
struct Source {
    /// The path, relative to the workspace root.
    path: &'static str,
    /// The content.
    content: &'static str,
}

/// The error of a compilation of the declarations.
#[derive(Debug, Error)]
pub(crate) enum DeclarationError {
    /// The directory for the results could not be created.
    #[error("cannot create a directory for the declarations of Kani: {0}")]
    Directory(#[source] io::Error),
    /// The compiler failed.
    #[error(transparent)]
    Compiler(#[from] ProcessError),
}

/// Returns the script that Cargo must call instead of the compiler.
pub(super) fn compiler() -> PathBuf {
    process::workspace_root().join(COMPILER)
}

/// Returns the flags with which the compiler finds the declarations. They change with the
/// declarations, so that Cargo compiles all crates again.
pub(super) fn flags() -> String {
    format!("-L {}", directory().display())
}

/// Compiles the declarations.
pub(super) fn compile() -> Result<(), DeclarationError> {
    fs::create_dir_all(directory()).map_err(DeclarationError::Directory)?;
    compile_crate(
        &MACROS,
        &["--crate-name=kani_macros", "--crate-type=proc-macro"],
    )?;
    let library = ["--crate-name=kani", "--crate-type=rlib", "--target", TARGET];
    compile_crate(&FUNCTIONS, &library)
}

/// Compiles one source file.
fn compile_crate(source: &Source, arguments: &[&str]) -> Result<(), DeclarationError> {
    let mut command = Command::new("rustc");
    command
        .args(["--edition=2024", "--deny=warnings"])
        .args(arguments)
        .arg("-L")
        .arg(directory())
        .arg("--out-dir")
        .arg(directory())
        .arg(source.path);
    Ok(process::run(&mut command)?)
}

/// Returns the directory with the compiled declarations.
fn directory() -> PathBuf {
    let mut version = DefaultHasher::new();
    [MACROS.content, FUNCTIONS.content].hash(&mut version);
    process::workspace_root()
        .join("target/check/proof-declarations")
        .join(format!("{:x}", version.finish()))
}
