//! Hints for commands and options of Docker that have another name in Kiln.
//!
//! `kiln run` accepts many options of `docker run`, so users also try the others. The similar names
//! that clap suggests would mislead them: `--firmware` for `--rm`, and `cpu` for `pull`.

use clap::error::{ContextKind, ContextValue, ErrorKind};

/// The commands of Docker that Kiln does not have, each with a hint.
const COMMANDS: [(&str, &str); 16] = [
    (
        "build",
        "build the image with Docker, and import it: `docker save app | kiln image import -`",
    ),
    ("checkpoint", "use `kiln snapshot create`"),
    ("images", "use `kiln image list`"),
    ("import", "use `kiln image import`"),
    ("info", "use `kiln doctor` and `kiln version`"),
    ("kill", "use `kiln stop --force`"),
    ("load", "use `kiln image import`"),
    ("ls", "use `kiln ps`"),
    ("port", "use `kiln forward`"),
    ("pull", "use `kiln image pull`"),
    ("restart", "use `kiln stop`, and then `kiln start`"),
    ("rmi", "use `kiln image remove`"),
    ("stats", "use `kiln metrics`"),
    ("top", "use `kiln exec VM -- ps`"),
    ("unpause", "use `kiln resume`"),
    ("wait", "use `kiln events`, which ends when the VM stops"),
];

/// The options of `docker run` that `kiln run` and `kiln create` do not have, each with a hint.
const OPTIONS: [(&str, &str); 10] = [
    (
        "--memory-swap",
        "a guest has the swap space that it creates",
    ),
    ("--mount", SHARE),
    ("--network", "use `--net`"),
    ("--publish", PORTS),
    (
        "--rm",
        "`kiln run` removes the VM when it stops, unless `--detach` is given",
    ),
    ("--tty", "use `--terminal`"),
    ("--volume", SHARE),
    ("-m", "use `--memory`, such as `--memory 512MiB`"),
    ("-p", PORTS),
    ("-v", SHARE),
];

/// The hint for published ports.
const PORTS: &str = "use `--net ports=8080:80`, or `kiln forward VM 8080:80` for a running VM";

/// The hint for volumes.
const SHARE: &str = "use `--share path=DIRECTORY`, and mount it in the guest with \
                     `mount -t virtiofs share0 /mnt`";

/// Replaces the suggestions of an error, if it is about a name that Docker has.
pub(crate) fn with_hint(mut error: clap::Error) -> clap::Error {
    let Some(hint) = hint(&error) else {
        return error;
    };
    // The usage can contain the similar name too.
    for misleading in [
        ContextKind::SuggestedArg,
        ContextKind::SuggestedSubcommand,
        ContextKind::Usage,
    ] {
        error.remove(misleading);
    }
    let hints = ContextValue::StyledStrs(vec![hint.into()]);
    error.insert(ContextKind::Suggested, hints);
    error
}

/// Returns the hint for an unknown name.
fn hint(error: &clap::Error) -> Option<&'static str> {
    let usage = error.get(ContextKind::Usage)?.to_string();
    let (kind, hints, commands): (_, &[_], &[_]) = match error.kind() {
        ErrorKind::InvalidSubcommand => (ContextKind::InvalidSubcommand, &COMMANDS, &["[OPTIONS]"]),
        ErrorKind::UnknownArgument => (ContextKind::InvalidArg, &OPTIONS, &["run", "create"]),
        _ => return None,
    };
    // `kiln image pull` exists, and other commands have other options.
    let command = usage
        .split_whitespace()
        .skip_while(|word| *word != "kiln")
        .nth(1)?;
    if !commands.contains(&command) {
        return None;
    }
    let ContextValue::String(name) = error.get(kind)? else {
        return None;
    };
    let found = hints.iter().find(|(known, _)| known == name);
    found.map(|(_, hint)| *hint)
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::Arguments;

    /// Returns the message for arguments that are invalid.
    fn message(words: &[&str]) -> String {
        let words = ["kiln"].iter().chain(words);
        with_hint(Arguments::try_parse_from(words).unwrap_err()).to_string()
    }

    #[test]
    fn names_of_docker_lead_to_those_of_kiln() {
        for (command, hint) in COMMANDS {
            let message = message(&[command]);
            assert!(message.contains(&format!("  tip: {hint}\n")), "{message}");
            assert_eq!(message.matches("tip:").count(), 1, "{message}");
        }
        for (option, hint) in OPTIONS {
            for command in ["run", "create"] {
                let message = message(&[command, option, "x", "alpine"]);
                assert!(message.contains(&format!("  tip: {hint}\n")), "{message}");
                assert_eq!(message.matches("tip:").count(), 1, "{message}");
                assert!(!message.contains("--firmware"), "{message}");
            }
        }
    }

    #[test]
    fn other_names_keep_their_suggestions() {
        assert!(message(&["stat"]).contains("'start'"));
        assert!(message(&["image", "ls"]).contains("'list'"));
        assert!(message(&["run", "--kernl", "x"]).contains("'--kernel'"));
        assert!(!message(&["stop", "--rm", "web"]).contains("kiln run"));
    }

    /// A hint must not name a command that does not exist.
    #[test]
    fn the_hints_name_existing_commands() {
        let hints = COMMANDS.iter().chain(&OPTIONS).map(|(_, hint)| hint);
        for command in hints.flat_map(|hint| hint.split("kiln ").skip(1)) {
            let words = command.split(['`', ' ']);
            let words = words.take_while(|word| word.starts_with(char::is_lowercase));
            let words = ["kiln"].into_iter().chain(words).chain(["--help"]);
            let help = Arguments::try_parse_from(words).unwrap_err();
            assert_eq!(help.kind(), ErrorKind::DisplayHelp, "{command}: {help}");
        }
    }
}
