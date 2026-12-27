//! Measured quantities and their preferred direction.

use serde::Serialize;

/// The preferred direction of a quantity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Better {
    /// Lower is better, as for a latency.
    Lower,
    /// Higher is better, as for a throughput.
    Higher,
}

/// A measured quantity.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Quantity {
    /// The name.
    #[serde(rename = "metric")]
    pub(crate) name: &'static str,
    /// The unit of the samples.
    pub(crate) unit: &'static str,
    /// The preferred direction.
    pub(crate) better: Better,
}

impl Quantity {
    /// Returns a duration in milliseconds, for which lower is better.
    pub(crate) const fn milliseconds(name: &'static str) -> Self {
        Self {
            name,
            unit: "ms",
            better: Better::Lower,
        }
    }

    /// Returns a duration in microseconds, for which lower is better.
    pub(crate) const fn microseconds(name: &'static str) -> Self {
        Self {
            name,
            unit: "µs",
            better: Better::Lower,
        }
    }

    /// Returns an amount of memory in MiB, for which lower is better.
    pub(crate) const fn mebibytes(name: &'static str) -> Self {
        Self {
            name,
            unit: "MiB",
            better: Better::Lower,
        }
    }

    /// Returns a quantity for which higher is better.
    pub(crate) const fn higher(name: &'static str, unit: &'static str) -> Self {
        Self {
            name,
            unit,
            better: Better::Higher,
        }
    }
}
