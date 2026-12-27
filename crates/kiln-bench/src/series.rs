//! Interleaved runs of a measurement for each VMM, and their samples.

use serde::Serialize;

use crate::quantity::{Better, Quantity};
use crate::statistics::MedianEstimate;
use crate::vmm::Vmm;

/// The samples of a metric.
#[derive(Debug, Serialize)]
pub(crate) struct Series {
    /// The measured quantity.
    #[serde(flatten)]
    pub(crate) quantity: Quantity,
    /// The samples of each VMM.
    pub(crate) results: Vec<VmmSamples>,
}

/// The samples of a VMM.
#[derive(Debug, Serialize)]
pub(crate) struct VmmSamples {
    /// The VMM.
    pub(crate) vmm: Vmm,
    /// The samples in chronological order.
    pub(crate) samples: Vec<f64>,
    /// The median, if there are enough samples.
    pub(crate) estimate: Option<MedianEstimate>,
}

impl VmmSamples {
    /// Returns an empty set of samples for a VMM.
    fn of(vmm: Vmm) -> Self {
        Self {
            vmm,
            samples: Vec::new(),
            estimate: None,
        }
    }
}

impl Series {
    /// Runs every VMM `runs` times, interleaved: A, B, A, B and so on. Each run returns one sample
    /// for each of the `quantities`. An additional first round is discarded. It fills the page
    /// cache for all VMMs equally.
    pub(crate) fn interleaved<E, const COUNT: usize>(
        quantities: [Quantity; COUNT],
        vmms: &[Vmm],
        runs: u32,
        mut run: impl FnMut(Vmm) -> Result<[f64; COUNT], E>,
    ) -> Result<[Self; COUNT], E> {
        for vmm in vmms {
            run(*vmm)?;
        }
        let mut series = quantities.map(|quantity| {
            let results = vmms.iter().map(|vmm| VmmSamples::of(*vmm)).collect();
            Self { quantity, results }
        });
        for _ in 0..runs {
            for (position, vmm) in vmms.iter().enumerate() {
                for (series, sample) in series.iter_mut().zip(run(*vmm)?) {
                    if let Some(result) = series.results.get_mut(position) {
                        result.samples.push(sample);
                    }
                }
            }
        }
        for result in series.iter_mut().flat_map(|series| &mut series.results) {
            result.estimate = MedianEstimate::from_samples(&result.samples);
        }
        Ok(series)
    }

    /// Returns the VMM whose median is significantly better than all others, if there is one.
    pub(crate) fn best(&self) -> Option<Vmm> {
        let is_better = |one: &MedianEstimate, other: &MedianEstimate| match self.quantity.better {
            Better::Lower => one.is_below(other),
            Better::Higher => other.is_below(one),
        };
        let beats_all = |candidate: &VmmSamples| {
            self.results
                .iter()
                .filter(|other| other.vmm != candidate.vmm)
                .all(|other| {
                    candidate
                        .estimate
                        .zip(other.estimate)
                        .is_some_and(|(candidate, other)| is_better(&candidate, &other))
                })
        };
        if self.results.len() < 2 {
            return None;
        }
        self.results
            .iter()
            .find(|candidate| beats_all(candidate))
            .map(|best| best.vmm)
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;

    const VMMS: [Vmm; 2] = [Vmm::Firecracker, Vmm::CloudHypervisor];

    #[test]
    fn runs_are_interleaved_after_a_discarded_round() {
        let mut order = Vec::new();
        let mut next = 0.0;
        let [first, second] = Series::interleaved(
            ["first", "second"].map(Quantity::milliseconds),
            &VMMS,
            2,
            |vmm| {
                order.push(vmm);
                next += 1.0;
                Ok::<_, Infallible>([next, -next])
            },
        )
        .unwrap();
        assert_eq!(order, [VMMS, VMMS, VMMS].concat());
        assert_eq!(first.results[0].samples, [3.0, 5.0]);
        assert_eq!(first.results[1].samples, [4.0, 6.0]);
        assert_eq!(second.results[1].samples, [-4.0, -6.0]);
    }

    #[test]
    fn the_best_interval_overlaps_no_other() {
        let best = |quantity: Quantity, difference: f64| {
            let mut next = 0.0;
            let [series] = Series::interleaved([quantity], &VMMS, 10, |vmm| {
                next += 1.0;
                let offset = if vmm == Vmm::Firecracker {
                    difference
                } else {
                    0.0
                };
                Ok::<_, Infallible>([next + offset])
            })
            .unwrap();
            series.best()
        };
        let latency = Quantity::milliseconds("latency");
        let throughput = Quantity::higher("throughput", "MiB/s");
        assert_eq!(best(latency, 100.0), Some(Vmm::CloudHypervisor));
        assert_eq!(best(throughput, 100.0), Some(Vmm::Firecracker));
        assert_eq!(best(latency, 0.0), None);
        assert_eq!(best(throughput, 0.0), None);
    }
}
