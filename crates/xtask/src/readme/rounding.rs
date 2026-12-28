//! The precision of the published numbers, which is the same in the chart and in the table.

/// Returns a value with one decimal, with two below 1, or with none from 100 on.
pub(super) fn measurement(value: f64) -> String {
    if value < 1.0 {
        format!("{value:.2}")
    } else if value < 100.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    }
}

/// Returns a value with two decimals, with one from 100 on, or with none and separators from 1,000
/// on.
pub(crate) fn exact(value: f64) -> String {
    if value < 100.0 {
        return format!("{value:.2}");
    }
    if value < 999.95 {
        return format!("{value:.1}");
    }
    let digits = format!("{value:.0}");
    let mut separated = String::new();
    for (position, digit) in digits.char_indices() {
        if position > 0 && (digits.len() - position).is_multiple_of(3) {
            separated.push(',');
        }
        separated.push(digit);
    }
    separated
}

/// Returns a value of at least 1 with one decimal, or none from 10 on.
pub(super) fn headline(value: f64) -> String {
    if value < 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precision_depends_on_the_magnitude() {
        assert_eq!(
            [0.494, 4.43, 21.5, 114.1].map(measurement),
            ["0.49", "4.4", "21.5", "114"]
        );
        assert_eq!([7.16, 43.4].map(headline), ["7.2", "43"]);
        assert_eq!(
            [0.232, 118.24, 999.96, 24_115.4, 1_234_567.0].map(exact),
            ["0.23", "118.2", "1,000", "24,115", "1,234,567"]
        );
    }
}
