//! Implementation of the kiln commands.
//!
//! Every command has a module. `run`, `serve` and `jail` have a VM in their own process, and share
//! the control thread. The other commands are clients of such a process.
#![deny(unsafe_code)]
// Messages must have the format that the user requested. The module `diagnostics` writes them.
#![deny(clippy::print_stderr)]

mod attach;
#[cfg_attr(not(target_os = "linux"), path = "background/absent.rs")]
mod background;
mod balloon;
mod change_state;
#[cfg(any(feature = "reference", all(test, target_os = "linux")))]
mod command_reference;
mod command_trace;
mod completion;
mod concurrent_operations;
mod config;
mod console;
#[cfg(target_os = "linux")]
mod control_thread;
mod copy_files;
mod cpu;
#[cfg(target_os = "linux")]
mod create;
mod debug;
mod deferred_options;
mod deferred_signals;
mod device;
mod diagnostics;
#[cfg(target_os = "linux")]
mod disk;
#[cfg(target_os = "linux")]
mod disk_flag;
#[cfg(target_os = "linux")]
mod doctor;
mod dump;
mod events;
mod exec;
mod explain;
#[cfg(target_os = "linux")]
mod expose;
mod failure;
mod field_flags;
#[cfg(target_os = "linux")]
mod fork;
mod forward;
#[cfg(target_os = "linux")]
mod host_features;
#[cfg(target_os = "linux")]
mod image;
#[cfg(target_os = "linux")]
mod image_vm;
#[cfg(target_os = "linux")]
mod inherited_files;
mod inspect;
#[cfg(target_os = "linux")]
mod jail;
mod kernel;
#[cfg(target_os = "linux")]
mod list;
#[cfg(target_os = "linux")]
mod log_file;
#[cfg(target_os = "linux")]
mod logs;
mod man_pages;
mod metrics;
#[cfg(target_os = "linux")]
mod migrate;
mod named_vm;
#[cfg(target_os = "linux")]
mod network;
mod network_flag;
#[cfg(target_os = "linux")]
mod one_vm;
mod output_format;
#[cfg(target_os = "linux")]
mod override_flags;
mod reclaim;
#[cfg(target_os = "linux")]
mod relay;
mod remote_vm;
mod resize;
#[cfg(target_os = "linux")]
mod run;
#[cfg(target_os = "linux")]
mod runtime_directory;
#[cfg(target_os = "linux")]
mod serve;
mod session_threads;
mod signals;
mod snapshot;
mod spec_file;
#[cfg(target_os = "linux")]
mod state_metrics;
mod stop;
mod terminal;
mod terminal_text;
mod update;
mod version;
mod vm_client;
#[cfg(target_os = "linux")]
mod vm_description;

#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use log::LevelFilter;

use crate::{
    attach::Attach,
    balloon::ShowBalloon,
    change_state::{Names, Remove},
    command_trace::CommandTrace,
    completion::Completion,
    config::Config,
    console::Console,
    copy_files::CopyFiles,
    cpu::Cpu,
    debug::Debug,
    deferred_options::Deferred,
    device::Devices,
    diagnostics::{LogFormat, report, tell},
    dump::DumpMemory,
    events::Events,
    exec::Exec,
    explain::Explain,
    failure::Failure,
    forward::Forward,
    inspect::Inspect,
    kernel::Kernels,
    man_pages::ManPages,
    metrics::ShowMetrics,
    named_vm::NamedVm,
    reclaim::Reclaim,
    resize::Resize,
    snapshot::Snapshots,
    stop::Stop,
    update::Update,
    version::ShowVersion,
};
#[cfg(target_os = "linux")]
use crate::{
    create::Create, disk::Disks, doctor::Doctor, expose::Expose, fork::Fork, image::Images,
    jail::Jail, list::List, logs::Logs, migrate::Migrate, network::Networks, relay::Relay,
    run::Run, serve::Serve,
};

/// The end of the help text.
#[cfg(target_os = "linux")]
const HELP: &str = "\
Examples:
  kiln doctor                                       # check the host
  kiln run --kernel vmlinux --disk rootfs.ext4      # press Ctrl-] to quit
  kiln run --detach --name web -f vm.toml
  kiln ps
  kiln console web

`kiln <COMMAND> --help` shows examples of each command. `kiln explain` describes an error code.";

/// The end of the help text.
#[cfg(not(target_os = "linux"))]
const HELP: &str = "\
Examples:
  kiln inspect https://10.0.0.2:7443
  kiln exec https://10.0.0.2:7443 -- uname -a
  kiln console https://10.0.0.2:7443
  kiln stop https://10.0.0.2:7443

VMs run only on Linux. On this system, the commands manage VMs that `kiln expose` makes available on
other hosts, and need the URL of a VM in place of its name.

`kiln <COMMAND> --help` shows examples of each command. `kiln explain` describes an error code.";

/// Virtual machine monitor for Linux KVM.
#[derive(Debug, Parser)]
#[command(name = "kiln", version, arg_required_else_help = true)]
#[command(after_help = HELP)]
struct Arguments {
    /// Log level on standard error: off, error, warn, info, debug or trace.
    #[arg(
        long = "log",
        global = true,
        env = "KILN_LOG",
        default_value = "warn",
        value_name = "LEVEL"
    )]
    log_level: LevelFilter,
    /// Format of the log on standard error: lines for people, or one JSON object per line.
    #[arg(
        long,
        global = true,
        env = "KILN_LOG_FORMAT",
        default_value = "text",
        value_name = "FORMAT",
        hide_possible_values = true,
        value_enum
    )]
    log_format: LogFormat,
    /// The command.
    #[command(subcommand)]
    command: Command,
}

/// The commands.
#[derive(Debug, Subcommand)]
enum Command {
    /// Create and start a VM, with its console on this terminal.
    #[cfg(target_os = "linux")]
    Run(Deferred<Run>),
    /// Create a background VM without starting it.
    #[cfg(target_os = "linux")]
    Create(Deferred<Create>),
    /// Start created or stopped VMs.
    #[command(after_help = "Example:\n  kiln start web")]
    Start(Deferred<Names>),
    /// Shut VMs down, and kill them after a timeout.
    Stop(Deferred<Stop>),
    /// Pause running VMs.
    #[command(after_help = "Example:\n  kiln pause web && kiln resume web")]
    Pause(Deferred<Names>),
    /// Resume paused VMs.
    #[command(after_help = "Example:\n  kiln pause web && kiln resume web")]
    Resume(Deferred<Names>),
    /// Remove VMs, with their logs and runtime files.
    #[command(name = "rm")]
    Remove(Deferred<Remove>),
    /// List the VMs of the current user.
    #[cfg(target_os = "linux")]
    #[command(name = "ps")]
    List(Deferred<List>),
    /// Print the state and the spec of a VM as JSON.
    Inspect(Deferred<Inspect>),
    /// Show or set the size of the memory balloon.
    Balloon(Deferred<ShowBalloon>),
    /// Reclaim the free memory of a guest immediately.
    Reclaim(Deferred<Reclaim>),
    /// Resize the vCPUs, the memory or the disks of a running VM.
    Resize(Deferred<Resize>),
    /// Update a running VM: egress rules, metadata, rate limits and other fields.
    Update(Deferred<Update>),
    /// Add disks and network cards to a running VM, and remove them.
    Device(Deferred<Devices>),
    /// Attach this terminal to the console of a VM.
    Console(Deferred<Console>),
    /// Attach this terminal to the program of a VM from a container image.
    Attach(Deferred<Attach>),
    /// Run a command in a guest.
    Exec(Deferred<Exec>),
    /// Copy files and directories between the host and a guest.
    #[command(name = "cp")]
    CopyFiles(Deferred<CopyFiles>),
    /// Forward TCP ports of this host to servers in a guest.
    Forward(Deferred<Forward>),
    /// Print the events of a VM until it stops.
    Events(Deferred<Events>),
    /// Print the console log of a background VM.
    #[cfg(target_os = "linux")]
    Logs(Deferred<Logs>),
    /// Print metrics of VMs in the Prometheus text format.
    Metrics(Deferred<ShowMetrics>),
    /// Write a crash dump of a guest, for debuggers of its kernel.
    Dump(Deferred<DumpMemory>),
    /// Attach a debugger to the kernel of a guest.
    Debug(Deferred<Debug>),
    /// Create, restore and manage snapshots.
    Snapshot(Deferred<Snapshots>),
    /// Clone a running VM.
    #[cfg(target_os = "linux")]
    Fork(Deferred<Fork>),
    /// Migrate a running VM to another host.
    #[cfg(target_os = "linux")]
    Migrate(Deferred<Migrate>),
    /// Merge the overlay layers of disks, and convert images.
    #[cfg(target_os = "linux")]
    Disk(Deferred<Disks>),
    /// Pull, import, list and remove container images.
    #[cfg(target_os = "linux")]
    Image(Deferred<Images>),
    /// Decompress aarch64 kernels, for a faster boot.
    Kernel(Deferred<Kernels>),
    /// Create and check CPU profiles, for guests that move between hosts.
    Cpu(Deferred<Cpu>),
    /// Serve the API for one VM, which a client creates.
    #[cfg(target_os = "linux")]
    Serve(Deferred<Serve>),
    /// Serve the API for one VM in a jail. Requires root.
    #[cfg(target_os = "linux")]
    Jail(Deferred<Jail>),
    /// Expose the API of a VM over the network, with mutual TLS.
    #[cfg(target_os = "linux")]
    Expose(Deferred<Expose>),
    /// Create networks for programs that use the SDKs.
    #[cfg(target_os = "linux")]
    Network(Deferred<Networks>),
    /// Connect standard input and output to the API of a VM, and pass file descriptors.
    #[cfg(target_os = "linux")]
    Relay(Deferred<Relay>),
    /// Explain the cause and the fix of an error code.
    Explain(Deferred<Explain>),
    /// Validate a VM spec, or print the schemas of the spec and the API.
    Config(Deferred<Config>),
    /// Print the version, and the features available on this host.
    Version(Deferred<ShowVersion>),
    /// Check whether this host can run VMs, and suggest fixes.
    #[cfg(target_os = "linux")]
    Doctor(Deferred<Doctor>),
    /// Print a shell completion script.
    Completion(Deferred<Completion>),
    /// Write the manual pages of all commands to a directory.
    #[command(hide = true)]
    ManPages(Deferred<ManPages>),
}

/// The unsuccessful end of a command.
#[derive(Debug)]
enum Error {
    /// The command failed.
    Failure(Failure),
    /// The command failed for some of the VMs, for these reasons.
    Failures(Vec<Failure>),
    /// The output of the command could not be written.
    Output(io::Error),
    /// Kiln could not run a command in a guest. This failure has a separate exit code.
    NotExecuted {
        /// The failure.
        failure: Failure,
        /// The exit code.
        exit_code: u8,
    },
    /// A command in a guest failed, and has reported the failure itself.
    Exited(u8),
}

impl Error {
    /// Returns an error with these failures, or success if there are none.
    fn unless_empty(failures: Vec<Failure>) -> Result<(), Self> {
        if failures.is_empty() {
            Ok(())
        } else {
            Err(Self::Failures(failures))
        }
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        Self::Failure(failure)
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Output(error)
    }
}

/// Returns the reference of all commands in `docs/commands.md`.
#[cfg(feature = "reference")]
#[must_use]
pub fn command_reference() -> String {
    command_reference::page()
}

/// Runs the command of this process's arguments, and returns the exit code. In a process that a
/// completion script has started, prints the candidates and ends the process instead.
///
/// # Safety
///
/// The process forks itself, for `kiln fork` and for the export of traces. The allocator of the
/// program must therefore support forks, and the process must not have other threads yet.
#[expect(unsafe_code, reason = "the process forks itself")]
pub unsafe fn run() -> ExitCode {
    completion::answer_shell();
    #[cfg(target_os = "linux")]
    let crash_report = kiln_crash_report::report_crashes();
    let output = &mut io::stdout().lock();
    let arguments = Arguments::parse();
    diagnostics::start(arguments.log_level, arguments.log_format);
    #[cfg(target_os = "linux")]
    if let Err(error) = crash_report {
        log::warn!("cannot install the crash report: {error}");
    }
    // SAFETY: the caller guarantees that the allocator supports forks. The logger does, because it
    // locks standard error before its state.
    #[cfg(target_os = "linux")]
    unsafe {
        kiln_vmm::allow_forks_with_threads();
    };
    // SAFETY: the caller guarantees that this process had no other threads, and the code above
    // starts none.
    let mut trace = unsafe { CommandTrace::begin(&arguments.command) };
    let result = arguments.command.run(output, &mut trace);
    if matches!(&result, Err(error) if !matches!(error, Error::Exited(_))) {
        trace.fail();
    }
    trace.end();
    log::logger().flush();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Failure(failure)) => {
            report(&failure);
            failure.exit_code()
        }
        Err(Error::Failures(failures)) => {
            for failure in &failures {
                report(failure);
            }
            failures
                .first()
                .map_or(ExitCode::FAILURE, Failure::exit_code)
        }
        Err(Error::NotExecuted { failure, exit_code }) => {
            report(&failure);
            ExitCode::from(exit_code)
        }
        Err(Error::Exited(code)) => ExitCode::from(code),
        // The reader has closed the pipe, such as `head`.
        Err(Error::Output(error)) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(Error::Output(error)) => {
            tell(format_args!("error: cannot write the output: {error}"));
            ExitCode::FAILURE
        }
    }
}

impl Command {
    /// Runs the command, and prints the result.
    fn run(
        self,
        output: &mut dyn Write,
        #[cfg_attr(
            not(target_os = "linux"),
            expect(unused_variables, reason = "only `kiln run` ends its trace early")
        )]
        trace: &mut CommandTrace,
    ) -> Result<(), Error> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Run(run) => run.run(output, trace)?,
            #[cfg(target_os = "linux")]
            Self::Create(create) => create.run(output)?,
            Self::Start(names) => names.for_each(NamedVm::start)?,
            Self::Stop(stop) => stop.run()?,
            Self::Pause(names) => names.for_each(|vm| vm.client().pause())?,
            Self::Resume(names) => names.for_each(|vm| vm.client().resume())?,
            Self::Remove(remove) => remove.into_inner().run(output)?,
            #[cfg(target_os = "linux")]
            Self::List(list) => list.run(output)?,
            Self::Inspect(inspect) => inspect.run(output)?,
            Self::Balloon(balloon) => balloon.run(output)?,
            Self::Reclaim(reclaim) => reclaim.run(output)?,
            Self::Dump(dump) => dump.run()?,
            Self::Debug(debug) => debug.run(output)?,
            Self::Resize(resize) => resize.run()?,
            Self::Update(update) => update.run()?,
            Self::Device(devices) => devices.run(output)?,
            Self::Console(console) => console.run()?,
            Self::Attach(attach) => attach.run()?,
            Self::Exec(exec) => exec.run()?,
            Self::CopyFiles(copy) => copy.run()?,
            Self::Forward(forward) => forward.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Logs(logs) => logs.run(output)?,
            Self::Metrics(metrics) => metrics.run(output)?,
            Self::Events(events) => events.run(output)?,
            Self::Snapshot(snapshots) => snapshots.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Fork(fork) => fork.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Migrate(migrate) => migrate.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Disk(disks) => disks.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Image(images) => images.run(output)?,
            Self::Kernel(kernels) => kernels.run()?,
            Self::Cpu(cpu) => cpu.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Serve(serve) => serve.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Jail(jail) => match jail.into_inner().run()? {},
            #[cfg(target_os = "linux")]
            Self::Expose(expose) => expose.into_inner().run(output)?,
            #[cfg(target_os = "linux")]
            Self::Network(networks) => networks.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Relay(relay) => relay.run(output)?,
            Self::Explain(explain) => explain.run(output)?,
            Self::Config(config) => config.run(output)?,
            Self::Version(version) => version.run(output)?,
            #[cfg(target_os = "linux")]
            Self::Doctor(doctor) => doctor.run(output)?,
            Self::Completion(completion) => completion.run(output)?,
            Self::ManPages(man_pages) => man_pages.run()?,
        }
        Ok(())
    }
}
