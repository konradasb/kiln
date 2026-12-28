//! Programs that Homebrew installs outside of `PATH`.
//!
//! Homebrew does not link the programs of a formula into its `bin` directory if macOS contains the
//! same programs, or if the name of the formula has a version, such as `llvm@22`.

use std::fs;
use std::path::{Path, PathBuf};

/// The directories in which Homebrew installs, on Apple silicon and on Intel.
const PREFIXES: [&str; 2] = ["/opt/homebrew", "/usr/local"];

/// Returns the directory with a program of a formula or of one of its versions.
pub(super) fn find(formula: &str, program: &str) -> Option<PathBuf> {
    let mut prefixes = PREFIXES.iter();
    prefixes.find_map(|prefix| find_in(Path::new(prefix), formula, program))
}

/// Like `find`, for one directory of Homebrew. The formula without a version is preferred, and then
/// the latest version.
fn find_in(prefix: &Path, formula: &str, program: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(prefix.join("opt")).ok()?;
    let installed = entries.filter_map(|entry| {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let version = match name.strip_prefix(formula)? {
            "" => u32::MAX,
            suffix => suffix.strip_prefix('@')?.parse().ok()?,
        };
        let programs = entry.path().join("bin");
        programs
            .join(program)
            .is_file()
            .then_some((version, programs))
    });
    installed.max().map(|(_, programs)| programs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_version_with_the_program_is_found() {
        let name = format!("kiln-xtask-homebrew-{}", std::process::id());
        let prefix = std::env::temp_dir().join(name);
        let install = |formula: &str, program: &str| {
            let programs = prefix.join("opt").join(formula).join("bin");
            fs::create_dir_all(&programs).unwrap();
            fs::write(programs.join(program), "").unwrap();
            programs
        };
        let find = || find_in(&prefix, "llvm", "llvm-ar");
        assert_eq!(find(), None);
        install("llvm@9", "llvm-ar");
        let latest = install("llvm@22", "llvm-ar");
        install("llvm@23", "clang");
        install("llvm-tools", "llvm-ar");
        assert_eq!(find(), Some(latest));
        let unversioned = install("llvm", "llvm-ar");
        assert_eq!(find(), Some(unversioned));
        fs::remove_dir_all(&prefix).unwrap();
    }
}
