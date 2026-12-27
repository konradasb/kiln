//! Credential helpers: programs that store or create the credentials for registries.

use std::io::{self, Read, Write};
use std::process::{Command, Stdio};

use serde::Deserialize;

use super::{Secret, TOKEN_USER};

/// The start of the name of each helper.
const PROGRAM_PREFIX: &str = "docker-credential-";

/// The maximum size of the output of a helper, in bytes.
const MAX_OUTPUT: u64 = 1 << 20;

/// The text of a helper that has no credentials for a registry, which is not an error.
const NOT_FOUND: &str = "credentials not found";

/// The answer of a helper.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    /// The user name.
    username: String,
    /// The password.
    secret: String,
}

/// Asks a helper for the secret of a registry.
pub(super) fn secret_from(helper: &str, registry: &str) -> Result<Secret, String> {
    // A name with a slash would be a path, whose first part is not the prefix.
    if helper.contains('/') {
        return Err(format!("`{helper}` is not the name of a credential helper"));
    }
    let program = format!("{PROGRAM_PREFIX}{helper}");
    let (is_success, output) = run(&program, registry)
        .map_err(|error| format!("the program `{program}` cannot be used ({error})"))?;
    if is_success {
        // The error of the parser could contain a part of the secret.
        let answer: Answer = serde_json::from_slice(&output)
            .map_err(|_| format!("the answer of `{program}` is invalid"))?;
        return Ok(answer.into());
    }
    let message = String::from_utf8_lossy(&output);
    if message.contains(NOT_FOUND) {
        return Ok(Secret::None);
    }
    let message = message.trim();
    Err(format!("the program `{program}` has failed ({message})"))
}

/// Runs a helper. Returns whether it was successful, and its output.
fn run(program: &str, registry: &str) -> io::Result<(bool, Vec<u8>)> {
    // Standard error stays connected, because a helper can ask the user for a password there.
    let mut process = Command::new(program)
        .arg("get")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    if let Some(mut input) = process.stdin.take() {
        // A helper without a need for the name can end early.
        let _ = input.write_all(registry.as_bytes());
    }
    let mut output = Vec::new();
    if let Some(source) = process.stdout.take() {
        source.take(MAX_OUTPUT).read_to_end(&mut output)?;
    }
    Ok((process.wait()?.success(), output))
}

impl From<Answer> for Secret {
    fn from(answer: Answer) -> Self {
        if answer.username == TOKEN_USER {
            return Self::IdentityToken(answer.secret);
        }
        Self::Password {
            name: answer.username,
            password: answer.secret,
        }
    }
}
