//! Tests of the whole command line.

use clap::{Command, CommandFactory};

use super::Arguments;

/// Returns the definition of the command line, with the options of all commands.
fn definition() -> Command {
    // `kiln help run` and similar commands have no examples.
    let mut command = Arguments::command().disable_help_subcommand(true);
    command.build();
    command
}

/// Returns a command and all its subcommands, with their full names.
fn with_subcommands(command: &Command, name: &str) -> Vec<(String, Command)> {
    let mut commands = vec![(name.to_owned(), command.clone())];
    for subcommand in command.get_subcommands() {
        let name = format!("{name} {}", subcommand.get_name());
        commands.extend(with_subcommands(subcommand, &name));
    }
    commands
}

/// Returns the calls of Kiln in a shell script.
fn calls(lines: &str) -> Vec<Vec<String>> {
    let mut calls = vec![vec![String::new()]];
    let mut quote = None;
    let mut is_comment = false;
    for letter in lines.replace("\\\n", " ").chars() {
        let call = calls.last_mut().unwrap();
        let word = call.last_mut().unwrap();
        match (letter, quote) {
            _ if is_comment && letter != '\n' => {}
            ('\'' | '"', None) => quote = Some(letter),
            (_, Some(end)) if letter == end => quote = None,
            ('#', None) if word.is_empty() => is_comment = true,
            ('\n' | '|' | '&' | '>' | '<' | '(' | ')' | ';', None) => {
                is_comment = false;
                // The number of a redirected file, as in `2>/dev/null`, is not an argument.
                if matches!(letter, '<' | '>') && word.parse::<u32>().is_ok() {
                    word.clear();
                }
                calls.push(vec![String::new()]);
            }
            (' ', None) if word.is_empty() => {}
            (' ', None) => call.push(String::new()),
            _ => word.push(letter),
        }
    }
    for call in &mut calls {
        call.retain(|word| !word.is_empty());
    }
    calls.retain(|call| call.first().is_some_and(|word| word == "kiln"));
    calls
}

#[test]
fn calls_are_split_as_in_a_shell() {
    let lines = "kiln a 'b c' \\\n  d # e\nls\nx=1 | kiln \"f'g\" 2>i && kiln h#i 5<j\n";
    assert_eq!(
        calls(lines),
        [
            vec!["kiln", "a", "b c", "d"],
            vec!["kiln", "f'g"],
            vec!["kiln", "h#i"]
        ]
    );
}

#[test]
fn the_definition_of_the_command_line_is_consistent() {
    Arguments::command().debug_assert();
}

#[test]
fn deferred_options_do_not_replace_the_description_of_a_command() {
    let definition = definition();
    let about = |name| {
        let command = definition.find_subcommand(name).unwrap();
        assert_eq!(command.get_long_about(), None);
        command.get_about().unwrap().to_string()
    };
    assert_eq!(about("exec"), "Run a command in a guest");
    // These commands share the type of their options.
    assert_eq!(about("pause"), "Pause running VMs");
    assert_eq!(about("start"), "Start created or stopped VMs");
}

#[test]
fn the_help_of_every_command_has_valid_examples() {
    for (name, command) in with_subcommands(&definition(), "kiln") {
        let help = command.get_after_help().unwrap_or_default().to_string();
        let examples = help.split("\n\n").next().unwrap();
        let (title, examples) = examples.split_once('\n').unwrap_or_default();
        assert!(["Example:", "Examples:"].contains(&title), "{name}: {help}");
        let calls = calls(examples);
        let is_shown = |call: &Vec<String>| call.join(" ").starts_with(&name);
        assert!(calls.iter().any(is_shown), "{name} is not in its examples");
        for call in calls {
            // Some commands exist only on Linux.
            if cfg!(target_os = "linux") || is_available(&call) {
                assert_is_valid(&call);
            }
        }
    }
}

/// Returns whether the command of a call exists on this system.
fn is_available(call: &[String]) -> bool {
    let mut command = definition();
    for word in &call[1..] {
        if !command.has_subcommands() {
            break;
        }
        match command.find_subcommand(word) {
            Some(subcommand) => command = subcommand.clone(),
            None => return false,
        }
    }
    true
}

/// Checks that the arguments of a call are valid.
fn assert_is_valid(call: &[String]) {
    let result = Arguments::command().try_get_matches_from(call);
    assert!(result.is_ok(), "{call:?}: {}", result.unwrap_err());
}

/// Returns the commands in the code blocks of a Markdown document. In a `console` block, only lines
/// after a prompt are commands.
fn commands(document: &str) -> String {
    let mut commands = String::new();
    // Every second part is a code block.
    for block in document.split("```").skip(1).step_by(2) {
        let (language, code) = block.split_once('\n').unwrap_or_default();
        let is_continued = |line: &str| line.ends_with('\\');
        match language {
            "sh" | "bash" => commands.push_str(code),
            "console" => {
                let mut is_command = false;
                for line in code.lines().map(str::trim) {
                    let command = line.strip_prefix("$ ");
                    if command.is_some() || is_command {
                        commands.push_str(command.unwrap_or(line));
                        commands.push('\n');
                    }
                    is_command = (command.is_some() || is_command) && is_continued(line);
                }
            }
            _ => {}
        }
    }
    commands
}

#[test]
fn the_commands_in_the_documentation_are_valid() {
    // Some commands and options exist only on Linux on x86-64.
    let is_complete = cfg!(all(target_os = "linux", target_arch = "x86_64"));
    let documents = [
        include_str!("../../../README.md"),
        include_str!("../../../docs/api.md"),
        include_str!("../../../docs/ARCHITECTURE.md"),
        include_str!("../../../docs/blog/fork-of-a-running-vm.md"),
        include_str!("../../../docs/commands.md"),
        include_str!("../../../docs/concepts.md"),
        include_str!("../../../docs/console.md"),
        include_str!("../../../docs/cookbook.md"),
        include_str!("../../../docs/cpu-profiles.md"),
        include_str!("../../../docs/crash-dumps.md"),
        include_str!("../../../docs/deadlines.md"),
        include_str!("../../../docs/debugging.md"),
        include_str!("../../../docs/disk-server-protocol.md"),
        include_str!("../../../docs/disks.md"),
        include_str!("../../../docs/DX-COMPARISON.md"),
        include_str!("../../../docs/errors.md"),
        include_str!("../../../docs/firecracker-and-cloud-hypervisor.md"),
        include_str!("../../../docs/firmware.md"),
        include_str!("../../../docs/forks.md"),
        include_str!("../../../docs/guest-agent.md"),
        include_str!("../../../docs/guest-distributions.md"),
        include_str!("../../../docs/hotplug.md"),
        include_str!("../../../docs/INTERFACE.md"),
        include_str!("../../../docs/jail.md"),
        include_str!("../../../docs/memory-server-protocol.md"),
        include_str!("../../../docs/memory.md"),
        include_str!("../../../docs/metadata.md"),
        include_str!("../../../docs/metrics.md"),
        include_str!("../../../docs/migration.md"),
        include_str!("../../../docs/monitoring.md"),
        include_str!("../../../docs/nested-virtualization.md"),
        include_str!("../../../docs/networks.md"),
        include_str!("../../../docs/oci-images.md"),
        include_str!("../../../docs/operations.md"),
        include_str!("../../../docs/pci-passthrough.md"),
        include_str!("../../../docs/pmem.md"),
        include_str!("../../../docs/remote-access.md"),
        include_str!("../../../docs/shared-directories.md"),
        include_str!("../../../docs/snapshot-format.md"),
        include_str!("../../../docs/snapshots.md"),
        include_str!("../../../docs/tracing.md"),
        include_str!("../../../docs/verifying-releases.md"),
        include_str!("../../../docs/vhost-user.md"),
        include_str!("../../../docs/vsock.md"),
        include_str!("../../../docs/writing-a-device.md"),
    ];
    for document in documents {
        for call in calls(&commands(document)) {
            if is_complete || is_available(&call) {
                assert_is_valid(&call);
            }
        }
    }
}

#[test]
fn commands_are_found_in_code_blocks_and_after_prompts() {
    let document = "kiln no\n```console\n$ kiln ps \\\n  --x\nkiln no\n```\n```sh\nkiln rm\n```\n";
    assert_eq!(commands(document), "kiln ps \\\n--x\nkiln rm\n");
}
