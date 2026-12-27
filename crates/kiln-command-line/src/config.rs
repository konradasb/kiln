//! `kiln config`: validation and schemas of specs.

use std::io::{self, Write};
use std::path::PathBuf;

use clap::{Args, Subcommand};
use kiln_spec::VmSpec;
use serde_json::Value;

use crate::Error;
use crate::failure::Failure;
use crate::spec_file;

/// The arguments of `kiln config`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln config validate vm.toml
  kiln config schema >vm.schema.json

`kiln run --file` and `kiln create --file` read a spec file.")]
pub(crate) struct Config {
    /// The subcommand.
    #[command(subcommand)]
    action: Action,
}

/// The subcommands of `kiln config`.
#[derive(Debug, Subcommand)]
enum Action {
    /// Validate a spec file, without opening the files that it refers to.
    #[command(after_help = "Example:\n  kiln config validate vm.toml")]
    Validate {
        /// Spec file: JSON if the name ends in .json, otherwise TOML.
        file: PathBuf,
    },
    /// Print the JSON Schema of the VM spec.
    #[command(after_help = "Example:\n  kiln config schema >vm.schema.json")]
    Schema,
    /// Print the `OpenAPI` document of the API.
    #[command(after_help = "Example:\n  kiln config openapi >openapi.json")]
    Openapi,
}

impl Config {
    /// Runs the subcommand, and prints its result.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        match &self.action {
            Action::Validate { file } => {
                let mut spec = spec_file::read(file)?;
                spec.name_devices();
                spec.validate().map_err(Failure::from)?;
                writeln!(output, "{} is valid", file.display())?;
            }
            Action::Schema => print(output, &VmSpec::json_schema())?,
            Action::Openapi => print(output, &kiln_api::openapi_document())?,
        }
        Ok(())
    }
}

/// Prints an indented JSON document.
fn print(output: &mut dyn Write, document: &Value) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *output, document)?;
    writeln!(output)
}
