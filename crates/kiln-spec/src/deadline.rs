//! The deadline of a VM.

use std::num::NonZeroU64;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Problem;
use crate::{SpecError, VmSpec};

/// A deadline that a client must extend before it passes. A deadline without any field has no
/// effect, and removes an existing one.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeadlineSpec {
    /// The time until the deadline, in milliseconds. It counts from the creation of the VM in its
    /// process, or from the last change of the deadline, and includes the time during which the
    /// host is suspended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_ms: Option<NonZeroU64>,
    /// What happens when the deadline passes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<DeadlineAction>,
}

/// What happens to a VM whose deadline passes. In both cases, the VM cannot run again until a
/// client extends or removes the deadline.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeadlineAction {
    /// The VM is paused.
    Pause,
    /// The VM is killed.
    Stop,
}

impl DeadlineSpec {
    /// Returns a deadline with this action.
    #[must_use]
    pub const fn new(after_ms: NonZeroU64, action: DeadlineAction) -> Self {
        Self {
            after_ms: Some(after_ms),
            action: Some(action),
        }
    }

    /// Returns the time until the deadline and its action, or `None` if there is no deadline.
    ///
    /// # Errors
    ///
    /// Fails if only one of the fields is set.
    pub fn rule(&self) -> Result<Option<(Duration, DeadlineAction)>, SpecError> {
        match (self.after_ms, self.action) {
            (Some(after), Some(action)) => Ok(Some((Duration::from_millis(after.get()), action))),
            (None, None) => Ok(None),
            (None, Some(_)) => Err(SpecError::new(Problem::MissingField).within_field("after_ms")),
            (Some(_), None) => Err(SpecError::new(Problem::MissingField).within_field("action")),
        }
    }
}

impl VmSpec {
    /// Checks the deadline.
    pub(crate) fn check_deadline(&self) -> Result<(), SpecError> {
        let Some(deadline) = &self.lifecycle.deadline else {
            return Ok(());
        };
        let rule = deadline.rule();
        rule.map(drop)
            .map_err(|error| error.within_field("deadline").within_field("lifecycle"))
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;
    use serde_json::json;

    use super::*;

    /// Returns the result of the validation of a spec with this deadline.
    fn validated(deadline: &serde_json::Value) -> Result<(), SpecError> {
        let spec = VmSpec::from_value(json!({
            "boot": { "kernel": "/vmlinux" },
            "lifecycle": { "deadline": deadline },
        }))?;
        spec.validate()
    }

    #[test]
    fn a_deadline_has_both_fields_or_none() {
        for valid in [
            json!({}),
            json!({ "after_ms": 1, "action": "pause" }),
            json!({ "after_ms": u64::MAX, "action": "stop" }),
        ] {
            validated(&valid).unwrap();
        }
        for (invalid, field, code) in [
            (json!({ "after_ms": 1 }), "action", ErrorCode::MissingField),
            (
                json!({ "action": "stop" }),
                "after_ms",
                ErrorCode::MissingField,
            ),
            // A client can compute zero from a lease that has expired.
            (
                json!({ "after_ms": 0, "action": "stop" }),
                "after_ms",
                ErrorCode::InvalidValue,
            ),
        ] {
            let error = validated(&invalid).unwrap_err();
            assert_eq!(error.pointer(), format!("/lifecycle/deadline/{field}"));
            assert_eq!(error.code(), code, "{error}");
        }
    }

    #[test]
    fn a_deadline_without_fields_is_none() {
        assert_eq!(DeadlineSpec::default().rule().unwrap(), None);
        let after = NonZeroU64::new(1500).unwrap();
        let deadline = DeadlineSpec::new(after, DeadlineAction::Pause);
        let expected = (Duration::from_millis(1500), DeadlineAction::Pause);
        assert_eq!(deadline.rule().unwrap(), Some(expected));
    }
}
