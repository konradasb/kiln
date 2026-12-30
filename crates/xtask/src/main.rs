//! Development tasks of Kiln: checks, builds, tests and benchmarks.
//!
//! The tasks are a Rust program instead of shell scripts, so that they behave identically on macOS
//! and Linux.
#![forbid(unsafe_code)]

mod architecture;
mod bench;
mod build;
mod build_output;
mod check;
mod cloud_images;
mod command_reference;
mod coverage;
mod distributions;
mod earlier_releases;
mod environment;
mod example_tests;
mod firmware;
mod fuzz;
mod guest;
mod guides;
mod host_kernels;
mod kvm_tests;
mod macos_signature;
mod node_package;
mod other_vmms;
mod pinned_download;
mod process;
mod prove;
mod readme;
mod regressions;
mod release_files;
mod sdk_documentation;
mod sdk_tests;
mod tools;

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::architecture::Architecture;
use crate::environment::{Files, Selection};
use crate::host_kernels::HostKernel;
use crate::kvm_tests::Instrumentation;

/// Development tasks of Kiln.
#[derive(Debug, Parser)]
#[command(name = "cargo xtask", version)]
struct Arguments {
    /// The task to run.
    #[command(subcommand)]
    task: Task,
}

/// The available tasks. The aliases are earlier names, which `--help` does not list.
#[derive(Debug, Subcommand)]
enum Task {
    /// Check whether the tools for development are installed, and print how to install them.
    Doctor,
    /// Run all checks of CI: format, lints, tests, documentation and dependencies.
    Check {
        /// Names of checks, after `--`. A part of a name selects all checks that contain it, and an
        /// unknown name prints the list. Without a name, all checks run.
        #[arg(last = true)]
        names: Vec<String>,
    },
    /// Build a static release binary, or all tests.
    Build {
        /// Target architecture.
        #[arg(long, value_enum, default_value_t = Architecture::X86_64)]
        architecture: Architecture,
        /// Build all tests, including those that require KVM, for execution on another machine.
        #[arg(long)]
        tests: bool,
    },
    /// Build the guest kernel and root file system for tests and benchmarks.
    #[command(alias = "guest")]
    BuildGuest {
        /// Target architecture.
        #[arg(long, value_enum, default_value_t = Architecture::X86_64)]
        architecture: Architecture,
    },
    /// Build the files of a release: programs, also for macOS, example guest, packages and SDKs.
    #[command(alias = "release")]
    PackRelease {
        /// Architecture of the files. The default is both, and the program for macOS.
        #[arg(long, value_enum)]
        architecture: Option<Architecture>,
    },
    /// Download the pinned releases of Firecracker and Cloud Hypervisor.
    #[command(alias = "releases")]
    DownloadVmms {
        /// Architecture of the releases.
        #[arg(long, value_enum, default_value_t = Architecture::X86_64)]
        architecture: Architecture,
    },
    /// Generate the feature tables and benchmark chart of the README, the changelog and the
    /// benchmark pages from `docs/`.
    #[command(alias = "readme")]
    GenerateReadme,
    /// Generate the reference documentation of the SDKs and the code of their guide in `docs/sdk`.
    #[command(alias = "sdk-reference")]
    GenerateSdkReference,
    /// Generate the reference of all commands and flags in `docs/commands.md`.
    #[command(alias = "command-reference")]
    GenerateCommandReference,
    /// Run all tests, including those that require KVM.
    Test {
        /// The environment.
        #[command(flatten)]
        on: Selection,
        /// Linux versions of the host, such as `6.1,7.3`. For each of them, the tests run in a VM
        /// with this kernel on the lab host. The default is the kernel of the environment.
        #[arg(
            long = "kernel",
            value_name = "VERSION",
            value_enum,
            value_delimiter = ','
        )]
        kernels: Vec<HostKernel>,
        /// Arguments for each test binary, after `--`.
        #[arg(last = true)]
        arguments: Vec<String>,
    },
    /// Run all tests, and report which share of the lines of each crate they execute.
    Coverage(coverage::Options),
    /// Fuzz all interfaces to guests and clients, starting with the corpus of previous runs.
    Fuzz {
        /// The environment.
        #[command(flatten)]
        on: Selection,
        /// The options for fuzzing.
        #[command(flatten)]
        options: fuzz::Options,
    },
    /// Prove with Kani that addresses and offsets from guests stay in bounds. Requires Docker.
    Prove(prove::Options),
    /// Boot common Linux distributions with their own kernel, and test Kiln's features with them.
    Distributions {
        /// The environment.
        #[command(flatten)]
        on: Selection,
        /// The distributions.
        #[command(flatten)]
        options: distributions::Options,
    },
    /// Boot cloud images of common Linux distributions with UEFI firmware, and test Kiln's features
    /// with them.
    CloudImages {
        /// The environment.
        #[command(flatten)]
        on: Selection,
        /// The images.
        #[command(flatten)]
        options: cloud_images::Options,
    },
    /// Build a release, and run the commands of the guides.
    #[command(alias = "guides")]
    TestGuides {
        /// The environment.
        #[command(flatten)]
        on: Selection,
    },
    /// Benchmark Kiln against the pinned releases.
    Bench {
        /// The environment.
        #[command(flatten)]
        on: Selection,
        /// Arguments for `kiln-bench`, after `--`.
        #[arg(last = true)]
        arguments: Vec<String>,
    },
    /// Compare benchmark results of Kiln with the published ones of the same host type.
    Regressions {
        /// The file `results.json` of the benchmark.
        file: PathBuf,
    },
    /// Manage the lab hosts.
    #[command(subcommand)]
    Host(HostTask),
}

/// The tasks for the lab hosts themselves.
#[derive(Debug, Subcommand)]
enum HostTask {
    /// Build Kiln, and copy it to the host.
    Sync {
        /// The environment.
        #[command(flatten)]
        on: Selection,
    },
    /// Check the other services of the lab host.
    Check {
        /// The environment.
        #[command(flatten)]
        on: Selection,
    },
    /// List the AWS hosts that cost money.
    List,
    /// Terminate all AWS hosts, also those of running tasks.
    Stop,
    /// Terminate the AWS hosts of a task when the standard input ends.
    #[command(hide = true)]
    Guard {
        /// The start of the client token of each host.
        token: String,
    },
    /// Remove the VM of `test --kernel` from the lab host when the standard input ends.
    #[command(hide = true)]
    RemoveNestedVm,
}

fn main() -> ExitCode {
    let arguments = Arguments::parse();
    match run(arguments.task) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

impl Task {
    /// Returns whether the task builds programs, for which the disk needs free space.
    fn builds(&self) -> bool {
        match self {
            Self::Doctor
            | Self::GenerateReadme
            | Self::GenerateSdkReference
            | Self::Regressions { .. }
            | Self::DownloadVmms { .. } => false,
            Self::Host(task) => matches!(task, HostTask::Sync { .. }),
            _ => true,
        }
    }
}

/// Runs a task.
fn run(task: Task) -> Result<(), Box<dyn Error>> {
    // Another task must not remove the programs of this one before its end.
    let _output = task.builds().then(build_output::make_room).transpose()?;
    match task {
        Task::Doctor => tools::report()?,
        Task::Check { names } => check::run(&names)?,
        Task::Build {
            architecture,
            tests: true,
        } => println!(
            "tests: {}",
            kvm_tests::build(architecture, Instrumentation::None)?.display()
        ),
        Task::Build { architecture, .. } => {
            println!("built {}", build::release(architecture, "kiln")?.display());
        }
        Task::BuildGuest { architecture } => guest::build(architecture)?,
        Task::PackRelease { architecture: None } => release_files::pack_all()?,
        Task::PackRelease {
            architecture: Some(one),
        } => release_files::pack_for(one)?,
        Task::DownloadVmms { architecture } => {
            println!(
                "downloaded to {}",
                other_vmms::fetch(architecture)?.display()
            );
        }
        Task::GenerateReadme => readme::write()?,
        Task::GenerateSdkReference => sdk_documentation::write()?,
        Task::GenerateCommandReference => command_reference::write()?,
        Task::Test {
            on,
            kernels,
            arguments,
        } if kernels.is_empty() => {
            kvm_tests::run(on.environment(), Instrumentation::None, arguments)?;
        }
        Task::Test {
            on,
            kernels,
            arguments,
        } => host_kernels::test(on.environment(), &kernels, arguments)?,
        Task::Coverage(options) => coverage::run(options)?,
        Task::Fuzz { on, options } => fuzz::run(on.environment(), &options)?,
        Task::Prove(options) => prove::run(&options)?,
        Task::Distributions { on, options } => distributions::run(on.environment(), &options)?,
        Task::CloudImages { on, options } => cloud_images::run(on.environment(), &options)?,
        Task::TestGuides { on } => guides::follow(on.environment())?,
        Task::Bench { on, arguments } => bench::run(on.environment(), arguments)?,
        Task::Regressions { file } => regressions::check(&file)?,
        Task::Host(HostTask::Sync { on }) => {
            let host = on.environment().host()?;
            let kiln = build::release(host.architecture(), "kiln")?;
            host.copy(&[Files::Single {
                from: vec![kiln],
                to: "",
            }])?;
        }
        Task::Host(HostTask::Check { on }) => on.environment().host()?.check()?,
        Task::Host(HostTask::List) => environment::list()?,
        Task::Host(HostTask::Stop) => environment::stop_all()?,
        Task::Host(HostTask::Guard { token }) => environment::guard(&token)?,
        Task::Host(HostTask::RemoveNestedVm) => environment::remove_nested_vm()?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn earlier_names_select_the_same_tasks() {
        let command = Arguments::command();
        for (earlier, name) in [
            ("guest", "build-guest"),
            ("release", "pack-release"),
            ("releases", "download-vmms"),
            ("readme", "generate-readme"),
            ("sdk-reference", "generate-sdk-reference"),
            ("command-reference", "generate-command-reference"),
            ("guides", "test-guides"),
        ] {
            let task = command.find_subcommand(earlier).unwrap();
            assert_eq!(task.get_name(), name);
            assert_eq!(task.get_visible_aliases().count(), 0);
        }
    }

    #[test]
    fn several_host_kernels_can_be_selected() {
        let words = [
            "xtask", "test", "--on", "lab", "--kernel", "6.1,7.3", "--kernel", "6.18",
        ];
        let words = words.into_iter().chain(["--", "vsock"]);
        let Task::Test {
            kernels, arguments, ..
        } = Arguments::parse_from(words).task
        else {
            panic!("another task");
        };
        let expected = [
            HostKernel::Linux6_1,
            HostKernel::Linux7_3,
            HostKernel::Linux6_18,
        ];
        assert_eq!(kernels, expected);
        assert_eq!(arguments, ["vsock"]);
        assert!(Arguments::try_parse_from(["xtask", "test", "--kernel", "6.2"]).is_err());
    }
}
