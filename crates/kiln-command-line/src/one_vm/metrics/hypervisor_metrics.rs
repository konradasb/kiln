//! The metrics that KVM collects for each vCPU.

use std::time::Duration;

use kiln_metrics::Exposition;
use kiln_vmm::{Statistic, StatisticValue};

use super::Numbers;

/// The number of buckets of KVM in one bucket of the metric, whose limits therefore grow by a factor
/// of four.
const MERGED_BUCKETS: usize = 2;

/// The first bucket of KVM with a limit of its own in the metric: 2^10 ns, about 1 µs.
const FIRST_LIMIT: usize = 10;

impl Numbers<'_> {
    /// Writes the numbers of events. KVM determines the names of the events.
    pub(super) fn write_hypervisor_events(&self, document: &mut Exposition) {
        let mut events = document.counter(
            "kiln_vcpu_kvm_events_total",
            "Events that KVM has counted for a vCPU, by their name in KVM.",
        );
        for (index, vcpu) in self.activity.vcpus.iter().enumerate() {
            for Statistic { name, value } in &vcpu.statistics {
                if let StatisticValue::Events(count) = value {
                    let labels = [
                        ("vm", self.name),
                        ("vcpu", &index.to_string()),
                        ("event", name),
                    ];
                    events.sample(&labels, *count);
                }
            }
        }
    }

    /// Writes the durations of halts.
    pub(super) fn write_halts(&self, document: &mut Exposition) {
        let mut halts = document.histogram(
            "kiln_vcpu_halt_seconds",
            "Time that a halted vCPU has waited for an interrupt, by phase.",
        );
        for (index, vcpu) in self.activity.vcpus.iter().enumerate() {
            for Statistic { name, value } in &vcpu.statistics {
                let (Some(phase), StatisticValue::Durations(counts)) =
                    (name.strip_prefix("halt_"), value)
                else {
                    continue;
                };
                let labels = [
                    ("vm", self.name),
                    ("vcpu", &index.to_string()),
                    ("phase", phase),
                ];
                let (buckets, longer) = merged_buckets(counts);
                halts.sample(&labels, &buckets, longer, total(&vcpu.statistics, name));
            }
        }
    }
}

/// Returns buckets with their limits, and the number of longer events. The bucket `n` of KVM has the
/// limit 2^n ns, and the last one has none.
fn merged_buckets(counts: &[u64]) -> (Vec<(Duration, u64)>, u64) {
    let Some((longer, counts)) = counts.split_last() else {
        return (Vec::new(), 0);
    };
    let (shortest, counts) = counts.split_at(counts.len().min(FIRST_LIMIT + 1));
    let groups = [shortest]
        .into_iter()
        .chain(counts.chunks(MERGED_BUCKETS))
        .scan(0, |end: &mut usize, group| {
            *end += group.len();
            let limit = u32::try_from(*end - 1).unwrap_or(u32::MAX);
            Some((
                Duration::from_nanos(1_u64.checked_shl(limit).unwrap_or(u64::MAX)),
                group.iter().sum(),
            ))
        });
    (groups.collect(), *longer)
}

/// Returns the total time of a statistic.
fn total(statistics: &[Statistic], wanted: &str) -> Duration {
    let total = statistics.iter().find_map(|statistic| match statistic {
        Statistic {
            name,
            value: StatisticValue::Time(time),
        } if name == wanted => Some(*time),
        _ => None,
    });
    total.unwrap_or_default()
}
