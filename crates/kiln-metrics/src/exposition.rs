//! Writer for the Prometheus text format.

use std::fmt::{self, Display, Formatter, Write};
use std::time::Duration;

use kiln_units::ByteSize;

/// The media type of the format.
pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// A metrics document.
///
/// ```
/// use kiln_metrics::Exposition;
///
/// let mut document = Exposition::default();
/// let mut frames = document.counter("frames_total", "Sent frames.");
/// frames.sample(&[("network", "lan")], 3_u64);
/// let text = document.into_text();
/// assert!(text.ends_with("counter\nframes_total{network=\"lan\"} 3\n"));
/// ```
#[derive(Clone, Debug, Default)]
pub struct Exposition {
    /// The text written so far.
    text: String,
}

/// A metric with all its samples. A metric without samples does not appear in the document.
#[derive(Debug)]
pub struct Family<'document> {
    /// The text of the document.
    text: &'document mut String,
    /// The name of the metric.
    name: &'static str,
    /// The description, in one line.
    help: &'static str,
    /// The type: `counter`, `gauge` or `histogram`.
    kind: &'static str,
    /// Whether a sample was written.
    has_samples: bool,
}

/// The value of a sample.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value {
    /// A number of items or bytes.
    Count(u64),
    /// A duration, written in seconds.
    Seconds(Duration),
}

impl Exposition {
    /// Adds a counter, which only increases. By convention, its name ends with `_total`.
    pub fn counter(&mut self, name: &'static str, help: &'static str) -> Family<'_> {
        self.family(name, help, "counter")
    }

    /// Adds a gauge, which can increase and decrease.
    pub fn gauge(&mut self, name: &'static str, help: &'static str) -> Family<'_> {
        self.family(name, help, "gauge")
    }

    /// Adds a histogram, which counts events by their size.
    pub fn histogram(&mut self, name: &'static str, help: &'static str) -> Histogram<'_> {
        Histogram(self.family(name, help, "histogram"))
    }

    /// Adds a metric of this type.
    fn family(&mut self, name: &'static str, help: &'static str, kind: &'static str) -> Family<'_> {
        Family {
            text: &mut self.text,
            name,
            help,
            kind,
            has_samples: false,
        }
    }

    /// Returns the document.
    #[must_use]
    pub fn into_text(self) -> String {
        self.text
    }
}

impl Family<'_> {
    /// Adds a sample. Its labels distinguish it from other samples of the metric.
    pub fn sample(&mut self, labels: &[(&str, &str)], value: impl Into<Value>) {
        self.write("", labels, value.into());
    }

    /// Writes a sample. The suffix extends the name of the metric.
    fn write(&mut self, suffix: &str, labels: &[(&str, &str)], value: Value) {
        let Self {
            text,
            name,
            help,
            kind,
            has_samples,
        } = self;
        if !*has_samples {
            text.extend(["# HELP ", name, " ", help, "\n"]);
            text.extend(["# TYPE ", name, " ", kind, "\n"]);
            *has_samples = true;
        }
        text.extend([name, suffix]);
        let mut separator = '{';
        for (label, value) in labels {
            text.push(separator);
            text.extend([label, "=\""]);
            text.extend(value.chars().map(Escaped));
            text.push('"');
            separator = ',';
        }
        if !labels.is_empty() {
            text.push('}');
        }
        // Writing to a `String` never fails.
        let _ = writeln!(text, " {value}");
    }
}

/// A histogram with all its samples.
#[derive(Debug)]
pub struct Histogram<'document>(Family<'document>);

impl Histogram<'_> {
    /// Adds the distribution of durations. Each bucket has the number of events up to its maximum
    /// duration, which excludes those in earlier buckets. `longer` is the number of longer events.
    pub fn sample(
        &mut self,
        labels: &[(&str, &str)],
        buckets: &[(Duration, u64)],
        longer: u64,
        sum: Duration,
    ) {
        let mut count = 0_u64;
        let mut write_bucket = |limit: &str, more: u64| {
            count = count.wrapping_add(more);
            let labels = [labels, &[("le", limit)]].concat();
            self.0.write("_bucket", &labels, count.into());
        };
        for (limit, more) in buckets {
            write_bucket(&Value::Seconds(*limit).to_string(), *more);
        }
        write_bucket("+Inf", longer);
        self.0.write("_sum", labels, sum.into());
        self.0.write("_count", labels, count.into());
    }
}

/// A character of a label value, with escaping.
struct Escaped(char);

impl Extend<Escaped> for String {
    fn extend<T: IntoIterator<Item = Escaped>>(&mut self, characters: T) {
        for Escaped(character) in characters {
            match character {
                '\\' => self.push_str("\\\\"),
                '"' => self.push_str("\\\""),
                '\n' => self.push_str("\\n"),
                other => self.push(other),
            }
        }
    }
}

impl Display for Value {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count(count) => count.fmt(formatter),
            Self::Seconds(time) => {
                write!(formatter, "{}.{:09}", time.as_secs(), time.subsec_nanos())
            }
        }
    }
}

impl From<u64> for Value {
    fn from(count: u64) -> Self {
        Self::Count(count)
    }
}

impl From<ByteSize> for Value {
    fn from(size: ByteSize) -> Self {
        Self::Count(size.as_u64())
    }
}

impl From<Duration> for Value {
    fn from(time: Duration) -> Self {
        Self::Seconds(time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_family_without_numbers_is_not_there() {
        let mut document = Exposition::default();
        document.gauge("nothing", "Nothing.");
        assert_eq!(document.into_text(), "");
    }

    #[test]
    fn labels_cannot_end_early() {
        let mut document = Exposition::default();
        let mut family = document.gauge("size_bytes", "The size.");
        let labels = [("vm", "a"), ("disk", "x\"} 1\nother \\")];
        family.sample(&labels, ByteSize::from_kib(1));
        family.sample(&[], 0_u64);
        let text = document.into_text();
        let samples: Vec<_> = text.lines().skip(2).collect();
        let expected = [
            r#"size_bytes{vm="a",disk="x\"} 1\nother \\"} 1024"#,
            "size_bytes 0",
        ];
        assert_eq!(samples, expected);
    }

    #[test]
    fn the_buckets_of_a_histogram_are_cumulative() {
        let mut document = Exposition::default();
        let mut histogram = document.histogram("wait_seconds", "Waits.");
        let buckets = [(Duration::from_micros(1), 3), (Duration::from_micros(4), 2)];
        histogram.sample(&[("vcpu", "0")], &buckets, 1, Duration::from_millis(2));
        let expected = r#"# HELP wait_seconds Waits.
# TYPE wait_seconds histogram
wait_seconds_bucket{vcpu="0",le="0.000001000"} 3
wait_seconds_bucket{vcpu="0",le="0.000004000"} 5
wait_seconds_bucket{vcpu="0",le="+Inf"} 6
wait_seconds_sum{vcpu="0"} 0.002000000
wait_seconds_count{vcpu="0"} 6
"#;
        assert_eq!(document.into_text(), expected);
    }

    #[test]
    fn times_are_in_seconds() {
        let time = Value::from(Duration::from_micros(12_000_034));
        assert_eq!(time.to_string(), "12.000034000");
    }
}
