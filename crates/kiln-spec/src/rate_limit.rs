//! Rate limits of devices.

use std::collections::BTreeMap;

use kiln_units::ByteSize;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{DiskSpec, NetworkSpec, SpecError, VmSpec, check_name, schema};

/// A rate limit for a device or a group of devices. Requests over the limit wait.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RateLimitSpec {
    /// The number of bytes per second. The default is unlimited.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::size")]
    pub bandwidth: Option<ByteSize>,
    /// The number of bytes allowed at once after a period below the limit. The default is the
    /// amount for 100 ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::size")]
    pub bandwidth_burst: Option<ByteSize>,
    /// The number of disk requests or network frames per second, of any size. The default is
    /// unlimited.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub operations: Option<u32>,
    /// The number of operations allowed at once after a period below the limit. The default is the
    /// amount for 100 ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operations_burst: Option<u32>,
}

impl RateLimitSpec {
    /// Checks the limit. A limit without any field is valid, and has no effect.
    ///
    /// # Errors
    ///
    /// Fails for a rate of zero, or for a burst without a rate.
    pub fn check(&self) -> Result<(), SpecError> {
        let zero = "a rate of zero would block all operations; remove the field for no limit";
        let no_rate = |rate| format!("a burst requires a `{rate}`");
        let error = if self.bandwidth == Some(ByteSize::ZERO) {
            SpecError::invalid(zero).within_field("bandwidth")
        } else if self.operations == Some(0) {
            SpecError::invalid(zero).within_field("operations")
        } else if self.bandwidth.is_none() && self.bandwidth_burst.is_some() {
            SpecError::invalid(no_rate("bandwidth")).within_field("bandwidth_burst")
        } else if self.operations.is_none() && self.operations_burst.is_some() {
            SpecError::invalid(no_rate("operations")).within_field("operations_burst")
        } else {
            return Ok(());
        };
        Err(error)
    }
}

impl VmSpec {
    /// Checks the shared rate limits.
    pub(crate) fn check_rate_limits(&self) -> Result<(), SpecError> {
        for (name, limit) in &self.rate_limits {
            check_name(name)
                .and_then(|()| limit.check())
                .map_err(|error| error.within_field(name).within_field("rate_limits"))?;
        }
        Ok(())
    }
}

impl DiskSpec {
    /// Checks the limits, and that the rate limit group exists.
    pub(crate) fn check_rate_limits(
        &self,
        groups: &BTreeMap<String, RateLimitSpec>,
    ) -> Result<(), SpecError> {
        check_limits([("rate_limit", self.rate_limit)])?;
        check_group(self.rate_limit_group.as_ref(), groups)
    }
}

impl NetworkSpec {
    /// Checks the limits, and that the rate limit group exists.
    pub(crate) fn check_rate_limits(
        &self,
        groups: &BTreeMap<String, RateLimitSpec>,
    ) -> Result<(), SpecError> {
        check_limits([
            ("receive_rate_limit", self.receive_rate_limit),
            ("send_rate_limit", self.send_rate_limit),
        ])?;
        check_group(self.rate_limit_group.as_ref(), groups)
    }
}

/// Checks the individual limits of a device, given with their field names.
fn check_limits<const COUNT: usize>(
    limits: [(&str, Option<RateLimitSpec>); COUNT],
) -> Result<(), SpecError> {
    for (name, limit) in limits {
        limit
            .map_or(Ok(()), |limit| limit.check())
            .map_err(|error| error.within_field(name))?;
    }
    Ok(())
}

/// Checks that the rate limit group of a device exists.
fn check_group(
    name: Option<&String>,
    groups: &BTreeMap<String, RateLimitSpec>,
) -> Result<(), SpecError> {
    match name {
        Some(name) if !groups.contains_key(name) => {
            let problem = format!("`rate_limits.{name}` does not exist");
            Err(SpecError::invalid(problem).within_field("rate_limit_group"))
        }
        _ => Ok(()),
    }
}
