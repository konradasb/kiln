//! Median and confidence interval.

use std::time::Duration;

use serde::Serialize;

/// The median of a set of samples, with its confidence interval.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct MedianEstimate {
    /// The median.
    pub(crate) median: f64,
    /// The lower end of the 95% confidence interval.
    pub(crate) low: f64,
    /// The upper end of the 95% confidence interval.
    pub(crate) high: f64,
}

/// The minimum number of samples for a 95% confidence interval.
pub(crate) const FEWEST_SAMPLES: usize = 6;

/// The maximum number of samples for an interval. The probability that all samples are on one side
/// of the median is 0.5 to the power of this number. Above about 1,000, it is too small for an
/// `f64`, and the calculation of the interval would not end.
pub(crate) const MOST_SAMPLES: u32 = 1000;

impl MedianEstimate {
    /// Estimates the median of the population of `samples`, or returns `None` for fewer than
    /// [`FEWEST_SAMPLES`].
    ///
    /// Both ends of the interval are samples. The number of samples below the true median follows a
    /// binomial distribution, regardless of the distribution of the samples. The method therefore
    /// makes no assumption about their shape. Latencies are skewed and have outliers, for which an
    /// interval around the mean would be wrong.
    ///
    /// There must be at most [`MOST_SAMPLES`].
    pub(crate) fn from_samples(samples: &[f64]) -> Option<Self> {
        if samples.len() < FEWEST_SAMPLES {
            return None;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable_by(f64::total_cmp);
        let below = samples_outside_interval(sorted.len());
        let low = *sorted.get(below)?;
        let high = *sorted.iter().rev().nth(below)?;
        let upper = *sorted.get(sorted.len() / 2)?;
        let lower = *sorted.get(sorted.len().checked_sub(1)? / 2)?;
        Some(Self {
            median: f64::midpoint(lower, upper),
            low,
            high,
        })
    }

    /// Returns whether this median is significantly lower than that of `other`: the intervals do
    /// not overlap.
    pub(crate) fn is_below(&self, other: &Self) -> bool {
        self.high < other.low
    }
}

/// Returns durations in milliseconds, in ascending order.
pub(crate) fn sorted_milliseconds(durations: &[Duration]) -> Vec<f64> {
    let milliseconds = durations.iter().map(|time| time.as_secs_f64() * 1000.0);
    let mut milliseconds: Vec<_> = milliseconds.collect();
    milliseconds.sort_unstable_by(f64::total_cmp);
    milliseconds
}

/// Returns the smallest of the `sorted` samples that at least `percent` % of them do not exceed, or
/// NaN without samples.
pub(crate) fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let rank = sorted.len().saturating_mul(percent).div_ceil(100);
    let sample = sorted.get(rank.saturating_sub(1));
    sample.copied().unwrap_or(f64::NAN)
}

/// Returns the number of samples, of `count`, that can be omitted at each end of an interval that
/// still covers the median with 95% confidence.
fn samples_outside_interval(count: usize) -> usize {
    // The loop adds up the binomial distribution with p = 1/2 while the probability that so few
    // samples are on one side of the median is at most 2.5%. It ends one sample after the last that
    // can be omitted.
    let mut probability = (0..count).fold(1.0_f64, |product, _| product / 2.0);
    let mut cumulative = probability;
    let mut outside: usize = 0;
    let mut successes = 0.0;
    let mut remaining = (0..count).fold(0.0, |sum, _| sum + 1.0);
    while cumulative <= 0.025 {
        outside += 1;
        successes += 1.0;
        probability *= remaining / successes;
        remaining -= 1.0;
        cumulative += probability;
    }
    outside.saturating_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_to(count: u32) -> Vec<f64> {
        (1..=count).map(f64::from).collect()
    }

    #[test]
    fn intervals_match_published_ranks() {
        // Ranks (from 1) of the 95% interval for a median, from the standard table of the binomial
        // distribution.
        for (count, low, high) in [
            (6, 1.0, 6.0),
            (10, 2.0, 9.0),
            (30, 10.0, 21.0),
            (50, 18.0, 33.0),
            (MOST_SAMPLES, 469.0, 532.0),
        ] {
            let estimate = MedianEstimate::from_samples(&one_to(count)).unwrap();
            assert_eq!(
                (estimate.low, estimate.high),
                (low, high),
                "of {count} samples"
            );
        }
    }

    #[test]
    fn the_median_of_an_even_count_is_between_the_middle_two() {
        let estimate = MedianEstimate::from_samples(&one_to(10)).unwrap();
        assert!((estimate.median - 5.5).abs() < f64::EPSILON);
    }

    #[test]
    fn order_and_outliers_do_not_matter() {
        let mut samples = one_to(30);
        let estimate = MedianEstimate::from_samples(&samples).unwrap();
        samples.reverse();
        samples[0] = 1e9;
        assert_eq!(MedianEstimate::from_samples(&samples).unwrap(), estimate);
    }

    #[test]
    fn a_percentile_is_a_sample() {
        let samples = one_to(1000);
        assert!((percentile(&samples, 50) - 500.0).abs() < f64::EPSILON);
        assert!((percentile(&samples, 99) - 990.0).abs() < f64::EPSILON);
        assert!((percentile(&one_to(3), 99) - 3.0).abs() < f64::EPSILON);
        assert!(percentile(&[], 50).is_nan());
    }

    #[test]
    fn too_few_samples_give_no_estimate() {
        assert_eq!(MedianEstimate::from_samples(&one_to(5)), None);
    }

    #[test]
    fn overlapping_intervals_are_not_significant() {
        let low = MedianEstimate {
            median: 1.0,
            low: 0.9,
            high: 1.1,
        };
        let overlapping = MedianEstimate {
            median: 1.2,
            low: 1.05,
            high: 1.3,
        };
        let above = MedianEstimate {
            median: 2.0,
            low: 1.9,
            high: 2.1,
        };
        assert!(!low.is_below(&overlapping));
        assert!(low.is_below(&above) && !above.is_below(&low));
    }
}
