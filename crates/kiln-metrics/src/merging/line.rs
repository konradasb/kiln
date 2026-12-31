//! Validation of the lines of a metrics document.
//!
//! Prometheus and the node exporter refuse a whole document because of a single invalid line. The
//! rules here are stricter than the format: they permit only what
//! [`Exposition`](crate::Exposition) writes.

/// The start of all names. The node exporter would mix other names with its own metrics.
const PREFIX: &str = "kiln_";

/// The endings of the time series of a histogram. No metric has a name with such an ending, because
/// it could collide with a histogram.
const HISTOGRAM_SUFFIXES: [&str; 3] = ["_bucket", "_sum", "_count"];

/// The type of a metric.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    /// A number that only increases.
    Counter,
    /// A number that can decrease.
    Gauge,
    /// The distribution of a duration.
    Histogram,
}

impl Kind {
    /// Returns the type with this name.
    fn named(name: &str) -> Option<Self> {
        match name {
            "counter" => Some(Self::Counter),
            "gauge" => Some(Self::Gauge),
            "histogram" => Some(Self::Histogram),
            _ => None,
        }
    }

    /// Returns the name in the document.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
            Self::Histogram => "histogram",
        }
    }
}

/// Returns the name of the metric and its description, if the line is a valid description.
pub(super) fn description(line: &str) -> Option<(&str, &str)> {
    let (name, text) = line.strip_prefix("# HELP ")?.split_once(' ')?;
    // A backslash would begin an escape sequence. Kiln writes none here.
    let is_plain = !text.contains(|character: char| character == '\\' || character.is_control());
    (is_name_of_metric(name) && is_plain).then_some((name, text))
}

/// Returns the name of the metric and its type, if the line is a valid type.
pub(super) fn kind(line: &str) -> Option<(&str, Kind)> {
    let (name, kind) = line.strip_prefix("# TYPE ")?.split_once(' ')?;
    let kind = Kind::named(kind)?;
    is_name_of_metric(name).then_some((name, kind))
}

/// Returns whether a metric of Kiln can have this name.
fn is_name_of_metric(name: &str) -> bool {
    name.starts_with(PREFIX)
        && is_identifier(name)
        && !HISTOGRAM_SUFFIXES
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

/// Returns whether the text consists of letters, digits and underscores, without a digit at the
/// start.
fn is_identifier(text: &str) -> bool {
    let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    text.bytes().all(is_allowed) && text.starts_with(|first: char| !first.is_ascii_digit())
}

/// Returns whether the text is a number as Kiln writes it, without a sign or an exponent.
fn is_number(text: &str) -> bool {
    let has_digits_only = text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.');
    has_digits_only && text.parse::<f64>().is_ok_and(f64::is_finite)
}

/// The identity of a time series. A document must not contain two samples of the same series.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Series<'text> {
    /// The name, with the suffix of a histogram.
    name: &'text str,
    /// The labels in alphabetical order, because their order in the line has no meaning.
    labels: Vec<(&'text str, &'text str)>,
}

impl<'text> Series<'text> {
    /// Returns the series of a sample, or `None` if the line is not a valid sample of the metric.
    pub(super) fn of_sample(line: &'text str, metric: &str, kind: Kind) -> Option<Self> {
        // The value of a label can contain a space, but the value of the sample cannot.
        let (series, value) = line.rsplit_once(' ')?;
        let (name, labels) = match series.split_once('{') {
            Some((name, labels)) => (name, labels_in(labels)?),
            None => (series, Vec::new()),
        };
        let suffix = name.strip_prefix(metric)?;
        let series = Self { name, labels };
        let has_valid_name = match kind {
            Kind::Counter | Kind::Gauge => suffix.is_empty(),
            Kind::Histogram if suffix == "_bucket" => series
                .label("le")
                .is_some_and(|limit| limit == "+Inf" || is_number(limit)),
            Kind::Histogram => HISTOGRAM_SUFFIXES.contains(&suffix),
        };
        (has_valid_name && is_number(value)).then_some(series)
    }

    /// Returns the value of a label, with its escape sequences.
    pub(super) fn label(&self, name: &str) -> Option<&'text str> {
        let label = self.labels.iter().find(|(label, _)| *label == name)?;
        Some(label.1)
    }
}

/// Returns the labels before a closing brace in alphabetical order, or `None` if they are invalid.
fn labels_in(text: &str) -> Option<Vec<(&str, &str)>> {
    let mut labels = Vec::new();
    let mut rest = text;
    loop {
        let (name, after_name) = rest.split_once("=\"")?;
        // Prometheus reserves names with two underscores.
        if !is_identifier(name) || name.starts_with("__") {
            return None;
        }
        let (value, after_value) = after_name.split_at_checked(length_of_value(after_name)?)?;
        labels.push((name, value));
        match after_value.strip_prefix("\",") {
            Some(next) => rest = next,
            None if after_value == "\"}" => break,
            None => return None,
        }
    }
    labels.sort_unstable();
    let has_duplicate = labels.windows(2).any(|pair| match pair {
        [(first, _), (second, _)] => first == second,
        _ => false,
    });
    (!has_duplicate).then_some(labels)
}

/// Returns the length of the value of a label up to its closing quotation mark, or `None` if the
/// value is invalid.
fn length_of_value(text: &str) -> Option<usize> {
    let mut characters = text.char_indices();
    while let Some((position, character)) = characters.next() {
        match character {
            '"' => return Some(position),
            '\\' => {
                let (_, escaped) = characters.next()?;
                matches!(escaped, '\\' | '"' | 'n').then_some(())?;
            }
            // `kiln metrics` escapes control characters for the terminal, which would make the
            // document invalid.
            other if other.is_control() => return None,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_samples_are_accepted() {
        for (line, kind) in [
            ("kiln_x 3", Kind::Gauge),
            (r#"kiln_x{vm="web"} 18446744073709551615"#, Kind::Counter),
            (
                r#"kiln_x{vm="a b",disk="\"\\\n, }"} 0.000000001"#,
                Kind::Gauge,
            ),
            (r#"kiln_x_bucket{vm="web",le="+Inf"} 3"#, Kind::Histogram),
            (r#"kiln_x_bucket{vm="web",le="0.5"} 3"#, Kind::Histogram),
            (r#"kiln_x_sum{vm="web"} 1.5"#, Kind::Histogram),
            (r#"kiln_x_count{vm="web"} 3"#, Kind::Histogram),
        ] {
            assert!(Series::of_sample(line, "kiln_x", kind).is_some(), "{line}");
        }
    }

    #[test]
    fn invalid_samples_are_refused() {
        for (line, kind) in [
            ("", Kind::Gauge),
            ("kiln_x", Kind::Gauge),
            ("kiln_x ", Kind::Gauge),
            ("kiln_x 1 1700000000", Kind::Gauge),
            ("kiln_x -1", Kind::Gauge),
            ("kiln_x .", Kind::Gauge),
            ("kiln_x NaN", Kind::Gauge),
            ("kiln_y 1", Kind::Gauge),
            ("kiln_x_count 1", Kind::Gauge),
            ("kiln_x{ garbage", Kind::Gauge),
            ("kiln_x{} 1", Kind::Gauge),
            (r#"kiln_x{vm="web" 1"#, Kind::Gauge),
            (r#"kiln_x{vm="web",} 1"#, Kind::Gauge),
            (r#"kiln_x{vm="web"}} 1"#, Kind::Gauge),
            (r#"kiln_x{vm="a",vm="b"} 1"#, Kind::Gauge),
            (r#"kiln_x{__name__="node_load1"} 1"#, Kind::Gauge),
            (r#"kiln_x{1="web"} 1"#, Kind::Gauge),
            (r#"kiln_x{="web"} 1"#, Kind::Gauge),
            (r#"kiln_x{vm="\t"} 1"#, Kind::Gauge),
            ("kiln_x{vm=\"\u{1b}\"} 1", Kind::Gauge),
            ("kiln_x 1", Kind::Histogram),
            ("kiln_x_bucket 1", Kind::Histogram),
            (r#"kiln_x_bucket{le="much"} 1"#, Kind::Histogram),
            (r#"kiln_x_total{vm="web"} 1"#, Kind::Histogram),
        ] {
            assert_eq!(Series::of_sample(line, "kiln_x", kind), None, "{line}");
        }
        // Go refuses a number that is too large, and Rust returns infinity.
        let large = format!("kiln_x 1{}", "0".repeat(400));
        assert_eq!(Series::of_sample(&large, "kiln_x", Kind::Gauge), None);
    }

    #[test]
    fn the_order_of_labels_has_no_meaning() {
        let series = |line| Series::of_sample(line, "kiln_x", Kind::Gauge).unwrap();
        let first = series(r#"kiln_x{vm="web",disk="a"} 1"#);
        assert_eq!(first, series(r#"kiln_x{disk="a",vm="web"} 2"#));
        assert_ne!(first, series(r#"kiln_x{disk="b",vm="web"} 1"#));
        assert_eq!(first.label("vm"), Some("web"));
    }

    #[test]
    fn invalid_headers_are_refused() {
        assert_eq!(
            description("# HELP kiln_x Text."),
            Some(("kiln_x", "Text."))
        );
        assert_eq!(kind("# TYPE kiln_x gauge"), Some(("kiln_x", Kind::Gauge)));
        for line in [
            "# HELP node_load1 Text.",
            "# HELP kiln_x \\t",
            "# HELP kiln_x \u{1b}",
            "# HELP kiln_x",
            "# HELP kiln_x{ Text.",
        ] {
            assert_eq!(description(line), None, "{line}");
        }
        for line in [
            "# TYPE node_load1 gauge",
            "# TYPE kiln_x nonsense",
            "# TYPE kiln_x gauge ",
            "# TYPE kiln_x_count gauge",
        ] {
            assert_eq!(kind(line), None, "{line}");
        }
    }
}
