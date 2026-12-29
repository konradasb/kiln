//! The part of a task that runs in an environment.

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// A program with its files and its results. All paths in an environment are relative to its lab
/// directory, which is also the working directory of the program.
#[derive(Debug)]
pub(crate) struct Job {
    /// The files that the program requires.
    pub(crate) files: Vec<Files>,
    /// The program.
    pub(crate) program: Program,
    /// The arguments of the program.
    pub(crate) arguments: Vec<String>,
    /// Environment variables for a script. They override those that the environment itself sets. A
    /// benchmark does not get them.
    pub(crate) variables: &'static [(&'static str, &'static str)],
    /// The directories with the results of the program.
    pub(crate) results: &'static [&'static str],
}

impl Job {
    /// Returns the environment variables as arguments of `env`.
    pub(super) fn assignments(&self) -> Vec<String> {
        let variables = self.variables.iter();
        variables
            .map(|(name, value)| format!("{name}={value}"))
            .collect()
    }

    /// Returns the path of the script, relative to the workspace root. Fails for a benchmark,
    /// which a VM would distort.
    pub(super) fn script(&self) -> Result<&'static str, Box<dyn Error>> {
        match self.program {
            Program::Script(script) | Program::PrivilegedScript(script) => Ok(script),
            Program::Benchmark(_) => Err("a test VM runs only scripts".into()),
        }
    }
}

/// The outcome of a script that has ended by itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum JobOutcome {
    /// The exit status was 0.
    Succeeded,
    /// The exit status was another one.
    Failed,
}

/// The program of a job.
#[derive(Debug)]
pub(crate) enum Program {
    /// A Bash script, relative to the workspace root. On a host with other purposes, it runs at the
    /// lowest priority and with a memory limit.
    Script(&'static str),
    /// Like `Script`, but the script requires root. Lab hosts run all scripts as root.
    PrivilegedScript(&'static str),
    /// A benchmark, relative to the lab directory. It runs at normal priority and without a memory
    /// limit, because both could change the results.
    Benchmark(&'static str),
}

/// Files that a job copies to an environment.
#[derive(Debug)]
pub(crate) enum Files {
    /// A directory that replaces the directory `to`.
    Directory {
        /// The local directory.
        from: PathBuf,
        /// The directory in the environment.
        to: &'static str,
    },
    /// Files that are added to the directory `to`.
    Single {
        /// The local files.
        from: Vec<PathBuf>,
        /// The directory in the environment. An empty path is the lab directory itself.
        to: &'static str,
    },
}

impl Files {
    /// Returns the directory in the environment.
    pub(super) fn destination(&self) -> &'static str {
        match self {
            Self::Directory { to, .. } | Self::Single { to, .. } => to,
        }
    }

    /// Copies the files to a lab directory on this machine.
    pub(super) fn copy_to(&self, lab: &Path) -> io::Result<()> {
        let to = lab.join(self.destination());
        match self {
            Self::Directory { from, .. } => replace_directory(from, &to),
            Self::Single { from, .. } => {
                fs::create_dir_all(&to)?;
                for file in from {
                    fs::copy(file, to.join(file.file_name().unwrap_or_default()))?;
                }
                Ok(())
            }
        }
    }
}

/// Replaces the directory `to` with a copy of `from`. On APFS, the copy shares its blocks with the
/// original.
pub(super) fn replace_directory(from: &Path, to: &Path) -> io::Result<()> {
    remove_directory(to)?;
    copy_directory(from, to)
}

/// Copies a directory with all files and subdirectories.
fn copy_directory(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let copy = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_directory(&entry.path(), &copy)?;
        } else {
            fs::copy(entry.path(), copy)?;
        }
    }
    Ok(())
}

/// Removes a directory if it exists.
pub(super) fn remove_directory(directory: &Path) -> io::Result<()> {
    match fs::remove_dir_all(directory) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Replaces the local results with those in a lab directory on this machine. A program that has
/// failed early has no results.
pub(super) fn save_results(job: &Job, lab: &Path, results: &Path) -> io::Result<()> {
    for name in job.results {
        if lab.join(name).exists() {
            replace_directory(&lab.join(name), &results.join(name))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use super::*;

    #[test]
    fn a_directory_is_replaced_and_single_files_are_added() {
        let root = env::temp_dir().join(format!("kiln-xtask-job-{}", process::id()));
        let (from, lab) = (root.join("from"), root.join("lab"));
        fs::create_dir_all(from.join("inner")).unwrap();
        fs::create_dir_all(lab.join("tests")).unwrap();
        fs::write(from.join("inner/new"), "new").unwrap();
        fs::write(lab.join("tests/old"), "old").unwrap();
        let single = Files::Single {
            from: vec![from.join("inner/new")],
            to: "tests",
        };
        single.copy_to(&lab).unwrap();
        assert!(lab.join("tests/old").exists() && lab.join("tests/new").exists());

        let directory = Files::Directory { from, to: "tests" };
        directory.copy_to(&lab).unwrap();
        assert_eq!(fs::read(lab.join("tests/inner/new")).unwrap(), b"new");
        assert!(!lab.join("tests/old").exists() && !lab.join("tests/new").exists());

        let job = Job {
            files: Vec::new(),
            program: Program::PrivilegedScript("lab/test-scripts/run-tests.sh"),
            arguments: Vec::new(),
            variables: &[("KILN_TEST_SECONDS", "600")],
            results: &["tests", "missing"],
        };
        assert_eq!(job.assignments(), ["KILN_TEST_SECONDS=600"]);
        let results = root.join("results");
        save_results(&job, &lab, &results).unwrap();
        assert!(results.join("tests/inner/new").exists() && !results.join("missing").exists());
        remove_directory(&root).unwrap();
        remove_directory(&root).unwrap();
    }
}
