//! Benchmarks against the pinned releases of other VMMs.

use std::error::Error;

use crate::environment::{Environment, Files, Job, Program};
use crate::regressions::{self, RegressionError};
use crate::{build, guest, releases};

/// The directory of the results.
const RESULTS: &str = "benchmarks";

/// Builds all required files, runs the benchmarks, and compares the results with the published ones.
/// `arguments` are passed to `kiln-bench`.
pub(crate) fn run(environment: Environment, arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    environment.check_benchmarks()?;
    let architecture = environment.architecture()?;
    let harness = build::release(architecture, "kiln-bench")?;
    let kiln = build::release(architecture, "kiln")?;
    let test_guest = build::release(architecture, "kiln-test-guest")?;
    let vmms = releases::fetch(architecture)?;
    guest::ensure_current(architecture)?;
    let mut guest = guest::files(&[
        architecture.kernel_file(),
        architecture.root_filesystem_file(),
    ]);
    guest.push(test_guest);

    let mut options = vec!["--output".to_owned(), RESULTS.to_owned()];
    if environment.is_rented() {
        // A permanent host may need the saved energy.
        options.push("--constant-clock".to_owned());
    }
    options.extend(arguments);
    environment.run(&[Job {
        files: vec![
            Files::Single {
                from: vec![harness],
                to: "",
            },
            Files::Directory {
                from: vmms,
                to: "vmms",
            },
            Files::Single {
                from: vec![kiln],
                to: "vmms",
            },
            Files::Single {
                from: guest,
                to: "guest",
            },
        ],
        program: Program::Benchmark("kiln-bench"),
        arguments: options,
        results: &[RESULTS],
    }])?;
    let results = environment.results().join(RESULTS).join("results.json");
    match regressions::check(&results) {
        Err(RegressionError::NotComparable(reason)) => println!("no comparison: {reason}"),
        checked => checked?,
    }
    Ok(())
}
