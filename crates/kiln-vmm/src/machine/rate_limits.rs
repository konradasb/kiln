//! The rate limiters for a spec.
//!
//! Each machine has new rate limiters, including the child of a fork and a restored VM. The limits
//! can change while the VM is running.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::Arc;

use kiln_net::NetworkLimits;
use kiln_rate_limit::{Rate, RateLimit, RateLimiter, RateLimits};
use kiln_spec::{DiskSpec, NetworkSpec, RateLimitSpec, SerialSpec, VmSpec};
use kiln_units::ByteSize;

/// The rate limiters of the groups, by name.
#[derive(Debug, Default)]
pub(crate) struct SharedLimiters(BTreeMap<String, Arc<RateLimiter>>);

impl SharedLimiters {
    /// Creates the rate limiters of a spec.
    pub(super) fn of_spec(spec: &VmSpec) -> Self {
        let limits = spec.rate_limits.iter();
        Self(
            limits
                .map(|(name, spec)| (name.clone(), Arc::new(RateLimiter::new(limit(spec)))))
                .collect(),
        )
    }

    /// Returns the rate limiter of a group.
    pub(crate) fn named(&self, name: &str) -> Option<&RateLimiter> {
        self.0.get(name).map(|limiter| &**limiter)
    }

    /// Returns the rate limits of a disk.
    pub(super) fn of_disk(&self, spec: &DiskSpec) -> RateLimits {
        self.with_group(spec.rate_limit.as_ref(), spec.rate_limit_group.as_ref())
    }

    /// Returns the rate limits of a network card.
    pub(super) fn of_network(&self, spec: &NetworkSpec) -> NetworkLimits {
        let group = spec.rate_limit_group.as_ref();
        NetworkLimits {
            receive: self.with_group(spec.receive_rate_limit.as_ref(), group),
            send: self.with_group(spec.send_rate_limit.as_ref(), group),
        }
    }

    /// Returns the rate limits of a device: its own and that of its group.
    fn with_group(&self, own: Option<&RateLimitSpec>, group: Option<&String>) -> RateLimits {
        // A valid spec contains the group.
        let shared = group.and_then(|name| self.0.get(name)).cloned();
        RateLimits::new(own.map_or_default(limit), shared)
    }
}

/// Returns the rate limits of the console.
pub(super) fn of_console(spec: &SerialSpec) -> RateLimits {
    RateLimits::new(spec.rate_limit.as_ref().map_or_default(limit), None)
}

/// Converts a rate limit in a spec.
pub(crate) fn limit(spec: &RateLimitSpec) -> RateLimit {
    let bandwidth = rate(
        spec.bandwidth.map(ByteSize::as_u64),
        spec.bandwidth_burst.map(ByteSize::as_u64),
    );
    let operations = rate(
        spec.operations.map(u64::from),
        spec.operations_burst.map(u64::from),
    );
    RateLimit {
        bandwidth,
        operations,
    }
}

/// Returns a rate, if it is limited. A valid spec has no rate of zero.
fn rate(per_second: Option<u64>, burst: Option<u64>) -> Option<Rate> {
    let per_second = per_second.and_then(NonZeroU64::new)?;
    Some(Rate { per_second, burst })
}
