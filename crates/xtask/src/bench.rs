//! Benchmarks against the pinned releases of other VMMs.

use std::error::Error;

use crate::environment::{Environment, Files, Job, Program};
use crate::regressions::{self, RegressionError};
use crate::{build, guest, other_vmms};

/// The directory of the results.
const RESULTS: &str = "benchmarks";

/// The options of `kiln-bench` that change the samples of each metric. Such results are not
/// comparable with the published ones.
const SAMPLE_OPTIONS: [&str; 2] = ["--runs", "--vmms"];

/// Builds all required files, runs the benchmarks, and compares the results with the published
/// ones. `arguments` are passed to `kiln-bench`.
pub(crate) fn run(environment: Environment, arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    environment.check_benchmarks()?;
    let architecture = environment.architecture()?;
    let harness = build::release(architecture, "kiln-bench")?;
    let kiln = build::release(architecture, "kiln")?;
    let test_guest = build::release(architecture, "kiln-test-guest")?;
    let vmms = other_vmms::fetch(architecture)?;
    guest::ensure_current(architecture)?;
    let mut guest = guest::files(&[
        architecture.kernel_file(),
        architecture.root_filesystem_file(),
    ]);
    guest.push(test_guest);

    let has_other_samples = has_other_samples(&arguments);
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
        variables: &[],
        results: &[RESULTS],
    }])?;
    if has_other_samples {
        let options = SAMPLE_OPTIONS.join(" or ");
        println!("no comparison with the published results, because of the option {options}");
        return Ok(());
    }
    let results = environment.results().join(RESULTS).join("results.json");
    match regressions::check(&results) {
        // Any lab host can run the benchmarks.
        Err(error @ RegressionError::UnknownHost { .. }) => println!("no comparison: {error}"),
        checked => checked?,
    }
    Ok(())
}

/// Returns whether the arguments of `kiln-bench` change the samples of each metric.
fn has_other_samples(arguments: &[String]) -> bool {
    arguments.iter().any(|argument| {
        let name = argument
            .split_once('=')
            .map_or(argument.as_str(), |(name, _)| name);
        SAMPLE_OPTIONS.contains(&name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_series_is_compared() {
        let is_partial = |arguments: &[&str]| {
            let arguments: Vec<_> = arguments.iter().map(ToString::to_string).collect();
            has_other_samples(&arguments)
        };
        assert!(!is_partial(&[]));
        assert!(!is_partial(&["--metrics", "cold-boot"]));
        assert!(is_partial(&["--metrics", "cold-boot", "--runs", "5"]));
        assert!(is_partial(&["--vmms=kiln"]));
    }
}
