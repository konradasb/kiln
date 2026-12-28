//! The LLVM programs that read the counters of instrumented programs.
//!
//! The format of the counters changes between versions of LLVM. The programs must therefore be
//! those of the Rust toolchain, and not those of the system.

use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::process;

/// The file name of the counters of all processes.
const COMBINED_PROFILE: &str = "combined.profdata";

/// The programs of the component `llvm-tools` of the Rust toolchain.
#[derive(Debug)]
pub(super) struct LlvmTools {
    /// The directory with the programs.
    directory: PathBuf,
}

impl LlvmTools {
    /// Finds the programs of the toolchain that compiles the workspace.
    pub(super) fn find() -> Result<Self, Box<dyn Error>> {
        let libraries = process::output(Command::new("rustc").args(["--print", "target-libdir"]))?;
        let directory = Path::new(libraries.trim()).with_file_name("bin");
        if directory.join("llvm-cov").exists() {
            Ok(Self { directory })
        } else {
            Err("the coverage requires `rustup component add llvm-tools`".into())
        }
    }

    /// Adds the counters of all files in the directory `profiles`, and writes the sums to a file in
    /// `directory`. Returns the path of this file.
    pub(super) fn combine(
        &self,
        profiles: &Path,
        directory: &Path,
    ) -> Result<PathBuf, Box<dyn Error>> {
        fs::create_dir_all(directory)?;
        let combined = directory.join(COMBINED_PROFILE);
        let mut merge = self.command("llvm-profdata");
        merge.args(["merge", "-sparse", "-o"]);
        output(merge.args([&combined, profiles]))?;
        Ok(combined)
    }

    /// Returns the executions of each line in the format of lcov, for the source files in the
    /// directory `sources`.
    pub(super) fn export(
        &self,
        profile: &Path,
        programs: &[PathBuf],
        sources: &Path,
    ) -> Result<String, Box<dyn Error>> {
        let mut export = self.command("llvm-cov");
        export.args(["export", "-format=lcov", "-skip-functions"]);
        export.arg("-instr-profile").arg(profile);
        for program in programs {
            export.arg("-object").arg(program);
        }
        output(export.arg("-sources").arg(sources))
    }

    /// Returns the command for a program.
    fn command(&self, name: &str) -> Command {
        Command::new(self.directory.join(name))
    }
}

/// Runs a program, and returns its standard output.
///
/// `llvm-cov` always warns about functions with mismatched data. These are functions that one
/// program contains and another one does not need, so nothing is missing. The standard error
/// therefore appears only in the error.
fn output(command: &mut Command) -> Result<String, Box<dyn Error>> {
    let output = command.output()?;
    if output.status.success() {
        Ok(String::from_utf8(output.stdout)?)
    } else {
        let program = OsString::from(command.get_program());
        let error = String::from_utf8_lossy(&output.stderr);
        Err(format!("{} failed: {}", program.display(), error.trim()).into())
    }
}
