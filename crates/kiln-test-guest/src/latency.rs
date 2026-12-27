//! Latency measurement with one-byte requests and responses over TCP.
//!
//! The method is that of the netperf test `TCP_RR`: one request at a time on a single connection.
//! The guest image is based on Alpine Linux, which has no packages for netperf or sockperf.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::num::ParseFloatError;
use std::time::{Duration, Instant};

use thiserror::Error;

/// Error during a latency measurement.
#[derive(Debug, Error)]
pub(crate) enum LatencyError {
    /// The connection could not be established, or failed.
    #[error("latency test with {address}: {source}")]
    Connection {
        /// The address of the server.
        address: String,
        /// The cause.
        source: io::Error,
    },
    /// The duration is not a number.
    #[error("`{text}` is not a number of seconds: {source}")]
    Seconds {
        /// The invalid text.
        text: String,
        /// The cause.
        source: ParseFloatError,
    },
    /// The duration is negative or too long.
    #[error("invalid duration: {seconds} seconds")]
    Duration {
        /// The requested duration.
        seconds: f64,
    },
    /// No round trip was completed within the duration.
    #[error("no round trip was completed within the duration")]
    NoRoundTrips,
}

/// The results of a measurement.
#[derive(Debug)]
pub(crate) struct RoundTrips {
    /// The duration of each round trip, in ascending order.
    sorted: Vec<Duration>,
    /// The duration of the whole measurement.
    elapsed: Duration,
}

impl RoundTrips {
    /// Returns a quantile. `permille` is 500 for the median.
    fn quantile(&self, permille: usize) -> Duration {
        let last = self.sorted.len().saturating_sub(1);
        let index = last.saturating_mul(permille).div_ceil(1000);
        self.sorted.get(index).copied().unwrap_or_default()
    }

    /// Returns the results as one line of JSON.
    pub(crate) fn to_json(&self) -> String {
        format!(
            "{{\"round_trips\":{},\"elapsed_ns\":{},\"p50_ns\":{},\"p99_ns\":{},\"p999_ns\":{}}}",
            self.sorted.len(),
            self.elapsed.as_nanos(),
            self.quantile(500).as_nanos(),
            self.quantile(990).as_nanos(),
            self.quantile(999).as_nanos(),
        )
    }
}

/// Parses a duration in seconds.
pub(crate) fn parse_duration(text: &str) -> Result<Duration, LatencyError> {
    let seconds: f64 = text.parse().map_err(|source| LatencyError::Seconds {
        text: text.to_owned(),
        source,
    })?;
    Duration::try_from_secs_f64(seconds).map_err(|_| LatencyError::Duration { seconds })
}

/// Serves requests at `address`, one connection at a time.
pub(crate) fn serve(address: &str) -> Result<(), LatencyError> {
    let failed = |source| LatencyError::Connection {
        address: address.to_owned(),
        source,
    };
    let listener = TcpListener::bind(address).map_err(failed)?;
    for connection in listener.incoming() {
        let stream = connection.map_err(failed)?;
        if let Err(error) = answer(stream) {
            eprintln!("the connection failed: {error}");
        }
    }
    Ok(())
}

/// Returns each received byte until the peer closes the connection.
fn answer(mut stream: TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut request = [0; 1];
    while stream.read(&mut request)? != 0 {
        stream.write_all(&request)?;
    }
    Ok(())
}

/// Sends requests to `address` for `duration`, one at a time.
pub(crate) fn measure(address: &str, duration: Duration) -> Result<RoundTrips, LatencyError> {
    let sorted_and_elapsed =
        exchange(address, duration).map_err(|source| LatencyError::Connection {
            address: address.to_owned(),
            source,
        })?;
    let (mut sorted, elapsed) = sorted_and_elapsed;
    if sorted.is_empty() {
        return Err(LatencyError::NoRoundTrips);
    }
    sorted.sort_unstable();
    Ok(RoundTrips { sorted, elapsed })
}

/// Returns the round trips in chronological order, and the elapsed time.
fn exchange(address: &str, duration: Duration) -> io::Result<(Vec<Duration>, Duration)> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_nodelay(true)?;
    let mut round_trips = Vec::new();
    let mut byte = [0; 1];
    let started = Instant::now();
    let mut now = started;
    while now.duration_since(started) < duration {
        stream.write_all(&byte)?;
        stream.read_exact(&mut byte)?;
        let finished = Instant::now();
        round_trips.push(finished.duration_since(now));
        now = finished;
    }
    Ok((round_trips, now.duration_since(started)))
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    fn round_trips(milliseconds: impl IntoIterator<Item = u64>) -> RoundTrips {
        let sorted = milliseconds
            .into_iter()
            .map(Duration::from_millis)
            .collect();
        RoundTrips {
            sorted,
            elapsed: Duration::from_secs(1),
        }
    }

    #[test]
    fn quantiles_of_a_thousand_round_trips() {
        let trips = round_trips(0..=1000);
        assert_eq!(trips.quantile(500), Duration::from_millis(500));
        assert_eq!(trips.quantile(999), Duration::from_millis(999));
    }

    #[test]
    fn quantiles_of_one_round_trip_are_that_round_trip() {
        assert_eq!(round_trips([7]).quantile(990), Duration::from_millis(7));
    }

    #[test]
    fn durations_must_be_positive_numbers() {
        assert_eq!(parse_duration("0.5").unwrap(), Duration::from_millis(500));
        assert!(matches!(
            parse_duration("-1"),
            Err(LatencyError::Duration { .. })
        ));
        assert!(matches!(
            parse_duration("soon"),
            Err(LatencyError::Seconds { .. })
        ));
    }

    #[test]
    fn a_server_answers_every_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        thread::spawn(move || answer(listener.accept().unwrap().0));
        let trips = measure(&address, Duration::from_millis(20)).unwrap();
        assert!(trips.elapsed >= Duration::from_millis(20));
        assert!(trips.quantile(0) <= trips.quantile(1000));
    }
}
