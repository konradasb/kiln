//! Errors of the API as problem details (RFC 9457).

use kiln_error_codes::ErrorCode;
use kiln_spec::SpecError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// The type is large, so functions return it in a box.
/// The cause of an error, and how to fix it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Problem {
    /// The URL of the documentation of the code.
    #[serde(rename = "type")]
    pub documentation: String,
    /// A short description of the code.
    pub title: String,
    /// The HTTP status.
    pub status: u16,
    /// The error code, such as `KILN-E0201`. A code never changes its meaning.
    pub code: String,
    /// What failed, and why.
    pub detail: String,
    /// How to fix this instance of the error, if there is more to say than in the documentation of
    /// the code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    /// The invalid field of the request, as a JSON Pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
}

impl Problem {
    /// Returns the problem for an error code.
    #[must_use]
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            documentation: code.url(),
            title: code.title().to_owned(),
            status: status_of(code),
            code: code.to_string(),
            detail: detail.into(),
            fix: None,
            pointer: None,
        }
    }

    /// Returns the problem for a VM that does not exist.
    #[must_use]
    pub fn no_vm(name: &str) -> Box<Self> {
        let detail = format!("VM `{name}` does not exist");
        Box::new(Self::new(ErrorCode::VmNotFound, detail))
    }

    /// Returns the problem of an invalid value at `pointer` in the request.
    #[must_use]
    pub fn invalid_value(pointer: impl Into<String>, detail: impl Into<String>) -> Box<Self> {
        Box::new(Self {
            pointer: Some(pointer.into()),
            ..Self::new(ErrorCode::InvalidValue, detail)
        })
    }

    /// Sets the fix.
    #[must_use]
    pub fn with_fix(self, fix: Option<String>) -> Self {
        Self { fix, ..self }
    }

    /// Returns the problem for an invalid spec in this field of a request.
    #[must_use]
    pub fn of_spec(error: &SpecError, field: &str) -> Self {
        let pointer = format!("{field}{}", error.pointer());
        Self {
            fix: error.fix(),
            pointer: Some(pointer).filter(|pointer| !pointer.is_empty()),
            ..Self::new(error.code(), error.to_string())
        }
    }
}

/// Returns the HTTP status for an error code, as documented in `docs/INTERFACE.md`.
fn status_of(code: ErrorCode) -> u16 {
    match code {
        ErrorCode::VmNotFound | ErrorCode::DeviceNotFound | ErrorCode::NoSuchPath => 404,
        ErrorCode::MethodNotAllowed => 405,
        ErrorCode::RequestTooLarge => 413,
        ErrorCode::UpgradeRequired => 426,
        // The resource is in use, possibly for a short time only.
        ErrorCode::DiskInUse
        | ErrorCode::TapInUse
        | ErrorCode::SnapshotInProgress
        | ErrorCode::SnapshotInterrupted
        | ErrorCode::ChangesUnknown
        | ErrorCode::WorkingSetUnknown => 409,
        // A program that Kiln depends on failed.
        ErrorCode::MemoryNotServed => 502,
        _ => match code.number() / 100 {
            1 | 8 => 503,
            2 | 4 | 5 => 422,
            3 => 409,
            7 => 400,
            9 => 504,
            // These codes only occur in commands.
            _ => 500,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_has_a_suitable_status() {
        for code in ErrorCode::ALL {
            let status = status_of(*code);
            let expected: &[u16] = match code.number() / 100 {
                1 | 8 => &[503],
                2 => &[422],
                3 => &[404, 409],
                4 => &[409, 422],
                5 => &[409, 422, 502],
                6 => &[409, 502],
                7 => &[400, 404, 405, 413, 426],
                9 => &[504],
                _ => &[500],
            };
            assert!(expected.contains(&status), "{code}: {status}");
        }
    }
}
