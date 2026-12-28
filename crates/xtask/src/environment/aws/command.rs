//! Requests to EC2 through the program `aws`.
//!
//! `xtask` needs few requests, and the AWS SDK for Rust would add an async runtime.

use std::io;
use std::process::Command;

use serde_json::Value;
use thiserror::Error;

use super::project::{InvalidName, Project};

/// The region of all hosts.
const REGION: &str = "us-east-2";

/// The error of a request.
#[derive(Debug, Error)]
pub(crate) enum AwsError {
    /// The name of the project is not valid.
    #[error(transparent)]
    Project(#[from] InvalidName),
    /// The program could not be started.
    #[error("cannot start `aws`, the command line interface of AWS: {0}")]
    Start(#[source] io::Error),
    /// AWS or the program refused the request.
    #[error("`aws ec2 {request}` failed: {message}")]
    Refused {
        /// The name of the request.
        request: String,
        /// The message of the program.
        message: String,
    },
    /// The answer is not valid JSON.
    #[error("the answer of `aws` is not valid JSON: {0}")]
    Answer(#[from] serde_json::Error),
}

impl AwsError {
    /// Returns the error code of AWS, such as `UnauthorizedOperation`.
    fn code(&self) -> Option<&str> {
        let Self::Refused { message, .. } = self else {
            return None;
        };
        let (_, rest) = message.split_once("An error occurred (")?;
        rest.split_once(')').map(|(code, _)| code)
    }

    /// Returns whether another zone may still have a spot instance.
    pub(super) fn is_lack_of_capacity(&self) -> bool {
        matches!(
            self.code(),
            Some("InsufficientInstanceCapacity" | "SpotMaxPriceTooLow" | "Unsupported")
        )
    }

    /// Returns whether the spot quota is in use. A terminated bare-metal host uses it for several
    /// more minutes.
    pub(super) fn is_lack_of_quota(&self) -> bool {
        self.code() == Some("MaxSpotInstanceCountExceeded")
    }

    /// Returns whether AWS does not know the instance, or not yet.
    pub(super) fn is_unknown_instance(&self) -> bool {
        self.code() == Some("InvalidInstanceID.NotFound")
    }
}

/// Sends a request to EC2, and returns the answer. The program repeats a failed request.
pub(super) fn request(arguments: &[&str]) -> Result<Value, AwsError> {
    send(Command::new("aws").args(["ec2"]).args(arguments), arguments)
}

/// Like [`request`], without repetition. A lack of capacity is an answer, and repetitions would
/// only delay the attempt in the next zone.
pub(super) fn request_once(arguments: &[&str]) -> Result<Value, AwsError> {
    let mut command = Command::new("aws");
    command.env("AWS_MAX_ATTEMPTS", "1");
    send(command.arg("ec2").args(arguments), arguments)
}

/// Runs the program with the profile of the project.
fn send(command: &mut Command, arguments: &[&str]) -> Result<Value, AwsError> {
    let profile = Project::from_environment()?.profile();
    let output = command
        .args(["--profile", &profile, "--region", REGION])
        .args(["--output", "json", "--no-cli-pager"])
        .output()
        .map_err(AwsError::Start)?;
    if !output.status.success() {
        return Err(AwsError::Refused {
            request: arguments.first().copied().unwrap_or_default().to_owned(),
            message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the error for a message of the program.
    fn refused(message: &str) -> AwsError {
        AwsError::Refused {
            request: "run-instances".to_owned(),
            message: message.to_owned(),
        }
    }

    #[test]
    fn a_lack_of_capacity_differs_from_other_errors() {
        let error = refused(
            "aws: [ERROR]: An error occurred (InsufficientInstanceCapacity) when calling the \
             RunInstances operation: There is no Spot capacity available",
        );
        assert!(error.is_lack_of_capacity() && !error.is_unknown_instance());
        let error = refused("An error occurred (MaxSpotInstanceCountExceeded) when calling it");
        assert!(error.is_lack_of_quota() && !error.is_lack_of_capacity());
        let error = refused("An error occurred (InvalidInstanceID.NotFound) when calling it");
        assert!(error.is_unknown_instance());
        assert!(!refused("Unable to locate credentials").is_lack_of_capacity());
    }
}
