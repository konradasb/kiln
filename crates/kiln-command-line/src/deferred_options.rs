//! Definition of a command's options only when the command is used.
//!
//! The definition of all commands with their help texts takes 0.4 ms on a small processor. It also
//! takes about 250 KiB of heap memory and stack, which the process of a VM would keep for its
//! lifetime (decision 0155).

use std::ops::Deref;

use clap::error::Error;
use clap::{ArgMatches, Args, Command, FromArgMatches};

use crate::shared_options::SharedOptions;

/// The options of a command, which are defined when the command is parsed or its help is printed.
///
/// `#[command(defer = true)]` of clap does the same, but the doc comment of `T` then replaces the
/// description of the command.
#[derive(Debug)]
pub(crate) struct Deferred<T>(Box<T>);

impl<T> Deref for Deferred<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> Deferred<T> {
    /// Returns the options.
    pub(crate) fn into_inner(self) -> T {
        *self.0
    }
}

impl<T: Args> Args for Deferred<T> {
    fn augment_args(command: Command) -> Command {
        command.defer(define::<T>)
    }

    fn augment_args_for_update(command: Command) -> Command {
        Self::augment_args(command)
    }
}

impl<T: FromArgMatches> FromArgMatches for Deferred<T> {
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, Error> {
        T::from_arg_matches(matches).map(|options| Self(Box::new(options)))
    }

    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), Error> {
        self.0.update_from_arg_matches(matches)
    }
}

/// Adds the options and those of all commands, and keeps the texts that the command already has.
fn define<T: Args>(command: Command) -> Command {
    let description = command.get_about().cloned();
    let examples = command.get_after_help().cloned();
    let command = SharedOptions::add_to(T::augment_args(command))
        .about(description.unwrap_or_default())
        .long_about(None);
    match examples {
        Some(examples) => command.after_help(examples),
        None => command,
    }
}
