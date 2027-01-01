//! Findings of `kiln doctor`.

use kiln_error_codes::ErrorCode;
use serde::Serialize;

/// The finding for one part of the host.
#[derive(Debug, Serialize)]
pub(super) struct Finding {
    /// The part.
    pub(super) subject: &'static str,
    /// The verdict.
    pub(super) verdict: Verdict,
    /// The observation, and its consequence for VMs.
    pub(super) detail: String,
    /// The fix, if one is necessary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) fix: Option<String>,
    /// How to keep the fix after a restart of the host, if the fix alone is temporary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) permanent_fix: Option<String>,
    /// The error code of the failure that this finding would cause.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) code: Option<ErrorCode>,
}

/// The verdict for a part of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Verdict {
    /// The part works.
    Good,
    /// VMs can run, but lack a feature.
    Limited,
    /// VMs cannot run.
    Failed,
}

impl Finding {
    /// Returns a finding without a problem.
    pub(super) fn good(subject: &'static str, detail: impl Into<String>) -> Self {
        Self {
            subject,
            verdict: Verdict::Good,
            detail: detail.into(),
            fix: None,
            permanent_fix: None,
            code: None,
        }
    }

    /// Returns a finding that limits VMs until it is fixed.
    pub(super) fn limited(
        subject: &'static str,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            verdict: Verdict::Limited,
            fix: Some(fix.into()),
            ..Self::good(subject, detail)
        }
    }

    /// Adds the setting that keeps the fix after a restart of the host.
    #[cfg(target_os = "linux")]
    pub(super) fn with_permanent_fix(self, fix: impl Into<String>) -> Self {
        Self {
            permanent_fix: Some(fix.into()),
            ..self
        }
    }

    /// Returns a finding that prevents all VMs.
    pub(super) fn failed(
        subject: &'static str,
        code: ErrorCode,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            verdict: Verdict::Failed,
            code: Some(code),
            ..Self::limited(subject, detail, fix)
        }
    }
}
