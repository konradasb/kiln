//! Statistics that the hypervisor collects for a vCPU.

use std::fmt::Debug;
use std::time::Duration;

use crate::HypervisorError;

/// A source of statistics. It can be read at any time from any thread, and does not interrupt the
/// vCPU.
pub trait StatisticsSource: Debug + Send + Sync {
    /// Returns the current statistics.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request, or returns an unknown format.
    fn read(&self) -> Result<Vec<Statistic>, HypervisorError>;
}

/// A statistic since the creation of the vCPU. The hypervisor determines the names, which differ
/// between architectures and versions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Statistic {
    /// The name, without a suffix for the unit or the kind.
    pub name: String,
    /// The value.
    pub value: StatisticValue,
}

/// The value of a statistic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StatisticValue {
    /// The number of events.
    Events(u64),
    /// The total time.
    Time(Duration),
    /// The numbers of events by their duration. The first element counts events shorter than 1 ns.
    /// Each following element counts events of up to twice the duration, and the last one also all
    /// longer events.
    Durations(Vec<u64>),
}
