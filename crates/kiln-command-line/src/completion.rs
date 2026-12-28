//! Completion of commands, options and VM names in a shell.
//!
//! `kiln completion` prints a short script for the shell. On each completion, the script runs
//! `kiln` with [`REQUEST`] in its environment, and `kiln` prints the candidates. The candidates
//! therefore always belong to the installed version, and include the VMs that exist at this time.

use std::ffi::OsStr;
use std::io::{self, Write};

use clap::{Arg, Args, Command, CommandFactory, ValueHint};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use clap_complete::env::Shells;
use clap_complete::{CompleteEnv, Shell};
use kiln_ssh_hosts::HostList;

use crate::Arguments;

/// The environment variable with the name of the shell that requests candidates.
const REQUEST: &str = "KILN_COMPLETE";

/// The arguments of `kiln completion`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  source <(kiln completion bash)                                # current shell only
  kiln completion bash >/etc/bash_completion.d/kiln
  kiln completion zsh >~/.zfunc/_kiln                           # a directory in $fpath
  kiln completion fish >~/.config/fish/completions/kiln.fish

New shells load the completions, which include the names of existing VMs. The scripts run `kiln`
from $PATH.")]
pub(crate) struct Completion {
    /// Shell to generate completions for.
    shell: Shell,
}

impl Completion {
    /// Prints the script.
    pub(crate) fn run(&self, output: &mut dyn Write) -> io::Result<()> {
        let shells = Shells::builtins();
        let shell = shells.completer(&self.shell.to_string());
        let shell = shell.ok_or(io::ErrorKind::Unsupported)?;
        shell.write_registration(REQUEST, "kiln", "kiln", "kiln", output)
    }
}

/// Prints the candidates and ends the process, if a completion script has started it.
pub(crate) fn answer_shell() {
    CompleteEnv::with_factory(completed_command)
        .var(REQUEST)
        .complete();
}

/// Returns the definition of the command line with the completion of values.
fn completed_command() -> Command {
    let mut command = Arguments::command();
    // This also adds the deferred options.
    command.build();
    with_completed_values(command)
}

/// Adds the completion of values to the arguments of a command and its subcommands.
fn with_completed_values(command: Command) -> Command {
    command
        .mut_args(with_completed_value)
        .mut_subcommands(with_completed_values)
}

/// Adds the completion of VM names, hosts or paths to an argument, depending on the name of its value.
fn with_completed_value(argument: Arg) -> Arg {
    let names = argument.get_value_names().unwrap_or_default();
    // `PATH|FIELDS` is a path or a list of fields.
    let mut names = names.iter().flat_map(|name| name.split('|'));
    let hint = names.find_map(|name| match name {
        "VM" => Some(ValueHint::Other),
        "HOST" => Some(ValueHint::Hostname),
        "DIRECTORY" | "SNAPSHOT" => Some(ValueHint::DirPath),
        "FILE" | "LAYER" | "PATH" | "SOCKET" => Some(ValueHint::FilePath),
        _ => None,
    });
    match hint {
        Some(ValueHint::Other) => argument.add(ArgValueCompleter::new(vms_with_prefix)),
        Some(ValueHint::Hostname) => argument.add(ArgValueCompleter::new(hosts_with_prefix)),
        Some(hint) => argument.value_hint(hint),
        None => argument,
    }
}

/// Returns the VMs whose names start with this text, and the beginning of `HOST/VM` for each host. A
/// completion must be quick, so it does not ask the hosts for their VMs.
fn vms_with_prefix(start: &OsStr) -> Vec<CompletionCandidate> {
    let hosts = host_names().into_iter().map(|name| name + "/");
    candidates(vm_names().into_iter().chain(hosts), start)
}

/// Returns the hosts whose names start with this text.
fn hosts_with_prefix(start: &OsStr) -> Vec<CompletionCandidate> {
    candidates(host_names(), start)
}

/// Returns the names that start with this text.
fn candidates(names: impl IntoIterator<Item = String>, start: &OsStr) -> Vec<CompletionCandidate> {
    let Some(start) = start.to_str() else {
        return Vec::new();
    };
    let names = names.into_iter().filter(|name| name.starts_with(start));
    names.map(CompletionCandidate::new).collect()
}

/// Returns the names of the hosts that the user has added.
fn host_names() -> Vec<String> {
    let hosts = HostList::of_user().map(|list| list.hosts());
    let hosts = hosts.unwrap_or_default();
    hosts.iter().map(|host| host.name().to_owned()).collect()
}

/// Returns the names of all VMs of the user. A completion cannot report an error, so there are no
/// names if the runtime directory is not readable.
#[cfg(target_os = "linux")]
fn vm_names() -> Vec<String> {
    let vms = crate::runtime_directory::RuntimeDirectory::of_user().existing_and_expected();
    let vms = vms.unwrap_or_default();
    vms.iter().map(|vm| vm.name().to_owned()).collect()
}

/// Returns no names, because VMs only exist on Linux.
#[cfg(not(target_os = "linux"))]
fn vm_names() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use clap::ValueEnum;

    use super::*;

    #[test]
    fn every_shell_has_a_script() {
        for &shell in Shell::value_variants() {
            let mut script = Vec::new();
            Completion { shell }.run(&mut script).unwrap();
            let script = String::from_utf8(script).unwrap();
            assert!(script.contains(REQUEST), "{shell}: {script}");
        }
    }

    #[test]
    fn values_are_completed_by_their_name() {
        let command = completed_command();
        for name in ["stop", "exec", "inspect", "rm"] {
            let command = command.find_subcommand(name).unwrap();
            let mut arguments = command.get_arguments();
            let completes = arguments.any(|argument| argument.get::<ArgValueCompleter>().is_some());
            assert!(completes, "{name}");
        }
        let explain = command.find_subcommand("explain").unwrap();
        let mut arguments = explain.get_arguments();
        assert!(arguments.all(|argument| argument.get::<ArgValueCompleter>().is_none()));
        let snapshots = command.find_subcommand("snapshot").unwrap();
        let create = snapshots.find_subcommand("create").unwrap();
        let mut arguments = create.get_arguments();
        assert!(arguments.any(|argument| argument.get_value_hint() == ValueHint::DirPath));
    }
}
