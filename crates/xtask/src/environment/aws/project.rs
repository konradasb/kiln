//! The name of the project in AWS, from which the names of its resources are derived.
//!
//! The configuration in `lab/infrastructure/aws/` creates these resources, and has a variable with
//! the same default.

use std::env::{self, VarError};
use std::ffi::OsString;
use std::path::PathBuf;

use thiserror::Error;

/// The environment variable that overrides the name.
const VARIABLE: &str = "KILN_AWS_PROJECT";

/// The name in the AWS account of the maintainers.
const DEFAULT_NAME: &str = "kiln-e2e";

/// The value of the environment variable is not a valid name.
#[derive(Debug, Error)]
#[error(
    "{VARIABLE} is {0:?}: a name consists of lower-case letters, digits and hyphens, and begins \
     with a letter"
)]
pub(crate) struct InvalidName(OsString);

/// A project in AWS.
#[derive(Debug)]
pub(super) struct Project {
    /// The name, which is also the value of the tag `Project` of each host.
    name: String,
}

impl Project {
    /// Returns the project in the environment variable, or the default.
    pub(super) fn from_environment() -> Result<Self, InvalidName> {
        match env::var(VARIABLE) {
            Ok(name) => Self::with_name(name),
            Err(VarError::NotPresent) => Self::with_name(DEFAULT_NAME.to_owned()),
            Err(VarError::NotUnicode(name)) => Err(InvalidName(name)),
        }
    }

    /// Returns the project with this name. A wildcard in the name would select the hosts of other
    /// projects.
    fn with_name(name: String) -> Result<Self, InvalidName> {
        let is_valid = name.starts_with(|first: char| first.is_ascii_lowercase())
            && name.chars().all(|character| {
                character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
            });
        if is_valid {
            Ok(Self { name })
        } else {
            Err(InvalidName(name.into()))
        }
    }

    /// Returns the profile with the access key of the lab tools. It can start hosts only from the
    /// launch templates, and terminate only the hosts of the project.
    pub(super) fn profile(&self) -> String {
        format!("{}-lab", self.name)
    }

    /// Returns the launch template of a host.
    pub(super) fn launch_template(&self, host: &str) -> String {
        format!("{}-{host}", self.name)
    }

    /// Returns the filter for the hosts of the project.
    pub(super) fn hosts_filter(&self) -> String {
        format!("Name=tag:Project,Values={}", self.name)
    }

    /// Returns the file with the SSH private key for the hosts.
    pub(super) fn private_key(&self) -> PathBuf {
        let home = env::home_dir().unwrap_or_default();
        home.join(".ssh").join(&self.name)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::process::workspace_root;

    #[test]
    fn the_default_is_that_of_the_infrastructure() {
        let file = workspace_root().join("lab/infrastructure/aws/variables.tf");
        let variables = fs::read_to_string(file).unwrap();
        let (_, project) = variables.split_once("variable \"project\"").unwrap();
        let default = project
            .lines()
            .find_map(|line| line.trim().strip_prefix("default"));
        assert_eq!(default.unwrap().trim(), format!("= \"{DEFAULT_NAME}\""));
    }

    #[test]
    fn a_name_cannot_select_other_projects() {
        assert!(Project::with_name("team-7".to_owned()).is_ok());
        for name in ["", "*", "kiln-*", "a,b", "--profile", "Kiln", "a b"] {
            assert!(Project::with_name(name.to_owned()).is_err(), "{name}");
        }
    }
}
