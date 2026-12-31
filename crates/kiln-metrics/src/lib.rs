//! VM metrics in the Prometheus text format.
//!
//! Each device updates its own counters in shared memory. A request for metrics reads the counters
//! without involving the device threads. The cost of the updates is below the measurement error.
#![forbid(unsafe_code)]

mod counter;
mod exposition;
mod merging;

pub use counter::{Counter, Gauge, Traffic, TrafficCounter};
pub use exposition::{CONTENT_TYPE, Exposition, Family, Histogram, Value};
pub use merging::{Document, merge};
