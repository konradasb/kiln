//! The directory that a test VM shares with its host.
//!
//! It contains the job, and receives the results. `lab/test-vm/run-job-as-init.sh` describes its
//! files, and uses them in the VM.

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::job::{self, Job, JobOutcome};
use crate::process;

/// The directory for the results and the status of the job.
const RESULTS: &str = "results";

/// The shared directory of one run.
#[derive(Debug)]
pub(super) struct JobShare(PathBuf);

impl JobShare {
    /// Creates the directory with the script of a job, but without the files that the job requires.
    /// `variables` are environment variables for the script, as `NAME=VALUE`. Those of the job
    /// override them.
    pub(super) fn create(
        directory: PathBuf,
        job: &Job,
        variables: &[String],
    ) -> Result<Self, Box<dyn Error>> {
        let script = process::workspace_root().join(job.script()?);
        // An interrupted run leaves its files behind.
        job::remove_directory(&directory)?;
        fs::create_dir_all(directory.join(RESULTS))?;
        fs::copy(script, directory.join("script.sh"))?;
        fs::write(directory.join("arguments"), lines(&job.arguments))?;
        let variables = [variables, &job.assignments()].concat();
        fs::write(directory.join("variables"), lines(&variables))?;
        fs::write(directory.join("result-names"), lines(job.results))?;
        Ok(Self(directory))
    }

    /// Returns the path of the directory.
    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    /// Returns the path of the directory with the results.
    pub(super) fn results(&self) -> PathBuf {
        self.0.join(RESULTS)
    }

    /// Replaces the results in the directory `results` with those of this run, and returns the
    /// outcome of the script.
    pub(super) fn save_results(
        &self,
        job: &Job,
        results: &Path,
    ) -> Result<JobOutcome, Box<dyn Error>> {
        job::save_results(job, &self.results(), results)?;
        match fs::read_to_string(self.results().join("status")) {
            Ok(status) if status.trim() == "0" => Ok(JobOutcome::Succeeded),
            Ok(_) => Ok(JobOutcome::Failed),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Err("the VM stopped before the end of the run".into())
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// Returns a text with one word per line.
fn lines(words: &[impl AsRef<str>]) -> String {
    let lines = words.iter().map(|word| format!("{}\n", word.as_ref()));
    lines.collect()
}

#[cfg(test)]
mod tests {
    use std::env;

    use super::super::job::Program;
    use super::*;

    #[test]
    fn a_share_contains_the_job_and_returns_its_outcome() {
        let root = env::temp_dir().join(format!("kiln-xtask-share-{}", std::process::id()));
        let job = Job {
            files: Vec::new(),
            program: Program::PrivilegedScript("lab/test-scripts/run-tests.sh"),
            arguments: vec!["vsock".to_owned(), "two words".to_owned()],
            variables: &[("KILN_TEST_SECONDS", "600")],
            results: &["test-logs"],
        };
        let defaults = ["KILN_TEST_SECONDS=1".to_owned()];
        let share = JobShare::create(root.join("share"), &job, &defaults).unwrap();
        let read = |name: &str| fs::read_to_string(share.path().join(name)).unwrap();
        assert!(read("script.sh").starts_with("#!"));
        assert_eq!(read("arguments"), "vsock\ntwo words\n");
        // The last value of a variable applies.
        assert_eq!(
            read("variables"),
            "KILN_TEST_SECONDS=1\nKILN_TEST_SECONDS=600\n"
        );
        assert_eq!(read("result-names"), "test-logs\n");

        let results = root.join("results");
        let error = share.save_results(&job, &results).unwrap_err();
        assert!(error.to_string().contains("stopped before"), "{error}");
        fs::create_dir(share.results().join("test-logs")).unwrap();
        for (status, outcome) in [("0\n", JobOutcome::Succeeded), ("1\n", JobOutcome::Failed)] {
            fs::write(share.results().join("status"), status).unwrap();
            assert_eq!(share.save_results(&job, &results).unwrap(), outcome);
        }
        assert!(results.join("test-logs").is_dir());
        job::remove_directory(&root).unwrap();
    }
}
