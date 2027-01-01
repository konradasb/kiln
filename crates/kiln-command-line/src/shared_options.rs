//! The options of all commands, which can also follow the name of the command.
//!
//! In clap, such an option is a global one, which clap copies to all commands at each start. Two of
//! them took half of the instructions of the parser. Therefore only the used command receives them,
//! at the same time as its own options.

use clap::{Args, Command};
use log::LevelFilter;

use crate::diagnostics::LogFormat;

/// The options of all commands.
#[derive(Debug, Args)]
pub(crate) struct SharedOptions {
    /// Log level on standard error: off, error, warn, info, debug or trace.
    #[arg(
        long = "log",
        env = "KILN_LOG",
        default_value = "warn",
        value_name = "LEVEL",
        value_parser = parse_level
    )]
    pub(crate) log_level: LevelFilter,
    /// Format of the log on standard error: lines for people, or one JSON object per line.
    #[arg(
        long,
        env = "KILN_LOG_FORMAT",
        default_value = "text",
        value_name = "FORMAT",
        hide_possible_values = true,
        value_enum
    )]
    pub(crate) log_format: LogFormat,
}

/// Parses a log level. The error of the crate `log` does not list the levels.
fn parse_level(text: &str) -> Result<LevelFilter, &'static str> {
    text.parse()
        .map_err(|_| "the levels are off, error, warn, info, debug and trace")
}

impl SharedOptions {
    /// Adds the options to a command that is used, and to its subcommands. Clap passes their values
    /// to `kiln` itself, which has the same options.
    pub(crate) fn add_to(command: Command) -> Command {
        let options = Self::augment_args(Command::default());
        let options = options.get_arguments().cloned();
        command.args(options.map(|option| option.global(true)))
    }
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::*;
    use crate::Arguments;

    /// Returns the level and the format in these arguments of `kiln`.
    fn parse(arguments: &str) -> (LevelFilter, LogFormat) {
        let words = ["kiln"].into_iter().chain(arguments.split(' '));
        let shared = Arguments::try_parse_from(words).unwrap().shared;
        (shared.log_level, shared.log_format)
    }

    #[test]
    fn the_options_have_any_position() {
        let expected = (LevelFilter::Debug, LogFormat::Json);
        for arguments in [
            "--log debug --log-format json version",
            "--log debug version --log-format json",
            "version --log debug --log-format=json",
            "snapshot --log debug inspect web --log-format json",
            "--log-format json snapshot inspect web --log=debug",
        ] {
            assert_eq!(parse(arguments), expected, "{arguments}");
        }
        assert_eq!(parse("version"), (LevelFilter::Warn, LogFormat::Text));
        // The last one counts, as before.
        assert_eq!(
            parse("--log info version --log debug").0,
            LevelFilter::Debug
        );
    }

    #[test]
    fn the_error_for_an_unknown_level_lists_the_levels() {
        let error = Arguments::try_parse_from(["kiln", "--log", "verbose", "version"]);
        let error = error.unwrap_err().to_string();
        for level in LevelFilter::iter() {
            let level = level.as_str().to_ascii_lowercase();
            assert!(error.contains(&level), "{level}: {error}");
        }
    }

    #[test]
    fn unused_commands_have_no_copies() {
        let mut kiln = Arguments::command();
        kiln.build();
        let copies = |command: &Command| {
            let mut options = command.get_arguments();
            options.any(|option| option.get_id() == "log_level")
        };
        // This builds all commands, so each of them must have the options.
        assert!(
            kiln.get_subcommands()
                .all(|it| copies(it) || it.get_name() == "help")
        );
        let mut kiln = Arguments::command();
        let words = ["kiln", "version"];
        kiln.try_get_matches_from_mut(words).unwrap();
        let with_copies = kiln.get_subcommands().filter(|it| copies(it));
        let with_copies: Vec<_> = with_copies.map(Command::get_name).collect();
        assert_eq!(with_copies, ["version"]);
    }
}
