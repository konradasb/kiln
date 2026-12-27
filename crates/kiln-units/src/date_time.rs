//! Conversion of Unix time to UTC dates and times.

use std::fmt::{self, Display, Formatter};
use std::time::Duration;

/// The number of seconds in a day. Unix time ignores leap seconds.
const DAY: u64 = 24 * 60 * 60;

/// The number of days in 400 years, the period of the Gregorian calendar.
const DAYS_IN_400_YEARS: u64 = 146_097;

/// A date and time in UTC, split into the fields of a real-time clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DateTime {
    /// The second, from 0 to 59.
    pub second: u8,
    /// The minute, from 0 to 59.
    pub minute: u8,
    /// The hour, from 0 to 23.
    pub hour: u8,
    /// The day of the week, from 1 (Sunday) to 7.
    pub weekday: u8,
    /// The day of the month, from 1.
    pub day: u8,
    /// The month, from 1 to 12.
    pub month: u8,
    /// The year.
    pub year: u64,
}

impl DateTime {
    /// Creates a date and time from a number of seconds since 1970-01-01.
    #[must_use]
    pub fn from_unix_time(seconds: u64) -> Self {
        let days = seconds / DAY;
        let (year, month, day) = date(days);
        Self {
            second: part(seconds, 60),
            minute: part(seconds / 60, 60),
            hour: part(seconds / 3600, 24),
            // 1970-01-01 was a Thursday.
            weekday: part(days.saturating_add(4), 7).saturating_add(1),
            day,
            month,
            year,
        }
    }
}

impl DateTime {
    /// Returns the last two digits of the year.
    #[must_use]
    pub fn year_of_century(&self) -> u8 {
        part(self.year, 100)
    }

    /// Returns the two digits of the year before the last two.
    #[must_use]
    pub fn century(&self) -> u8 {
        part(self.year / 100, 100)
    }
}

/// Formats the date and time as in RFC 3339, without the time zone.
impl Display for DateTime {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let Self {
            second,
            minute,
            hour,
            day,
            month,
            year,
            ..
        } = self;
        write!(
            formatter,
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"
        )
    }
}

/// Formats a Unix time as in RFC 3339, in UTC and with milliseconds.
#[must_use]
pub fn rfc3339(since_1970: Duration) -> String {
    let time = DateTime::from_unix_time(since_1970.as_secs());
    format!("{time}.{:03}Z", since_1970.subsec_millis())
}

/// Returns the remainder of a division by a small number.
fn part(number: u64, divisor: u8) -> u8 {
    number
        .checked_rem(divisor.into())
        .and_then(|rest| u8::try_from(rest).ok())
        .unwrap_or(0)
}

/// Returns the year, month and day for a number of days since 1970-01-01.
///
/// The function implements the algorithm `civil_from_days` by Howard Hinnant. Years start on 1
/// March, so that a leap day is the last day of a year. The number of days in any 64-bit number of
/// seconds is too small to overflow the arithmetic.
fn date(days: u64) -> (u64, u8, u8) {
    let days = days + 719_468;
    let era = days / DAYS_IN_400_YEARS;
    let day_of_era = days % DAYS_IN_400_YEARS;
    // Every 4th year is a leap year, except every 100th, but including every 400th.
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // Starting from March, each group of five months has 153 days.
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let (month, next_year) = if month_from_march < 10 {
        (month_from_march + 3, 0)
    } else {
        (month_from_march - 9, 1)
    };
    let year = year_of_era + era * 400 + next_year;
    (year, part(month, u8::MAX), part(day, u8::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the year, month, day and weekday of a day.
    fn day(days: u64) -> (u64, u8, u8, u8) {
        let time = DateTime::from_unix_time(days * DAY);
        (time.year, time.month, time.day, time.weekday)
    }

    #[test]
    fn every_day_of_800_years_follows_the_one_before() {
        let is_leap_year = |year: u64| {
            year.is_multiple_of(4) && !year.is_multiple_of(100) || year.is_multiple_of(400)
        };
        let mut expected = (1970, 1, 1, 5);
        for days in 0..DAYS_IN_400_YEARS * 2 {
            assert_eq!(day(days), expected);
            let (year, month, date, weekday) = expected;
            let month_length = match month {
                2 if is_leap_year(year) => 29,
                2 => 28,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            let weekday = weekday % 7 + 1;
            expected = match (month, date) {
                (12, 31) => (year + 1, 1, 1, weekday),
                (_, date) if date == month_length => (year, month + 1, 1, weekday),
                _ => (year, month, date + 1, weekday),
            };
        }
    }

    #[test]
    fn the_time_of_day_is_what_is_left_of_the_day() {
        // `date -u -d @1797891936` prints `Mon Dec 21 22:25:36 UTC 2026`.
        let time = DateTime::from_unix_time(1_797_891_936);
        assert_eq!((time.hour, time.minute, time.second), (22, 25, 36));
        assert_eq!((time.month, time.day, time.weekday), (12, 21, 2));
        assert_eq!(time.to_string(), "2026-12-21T22:25:36");
        let _ = DateTime::from_unix_time(u64::MAX);
        let text = rfc3339(Duration::from_millis(1_797_891_936_007));
        assert_eq!(text, "2026-12-21T22:25:36.007Z");
    }
}
