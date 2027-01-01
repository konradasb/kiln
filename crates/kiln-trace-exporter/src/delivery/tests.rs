//! Tests of the delivery, with a collector in the test.

use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::sync::mpsc::{Receiver, channel};
use std::{env, fs, process, thread};

use super::*;

/// Reads a request with a body, and returns the head and the body.
fn read_request(stream: impl Read) -> (String, String) {
    let mut stream = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(stream.read_line(&mut head).unwrap(), 0, "{head}");
    }
    let length = head.split_once("Content-Length: ").unwrap().1;
    let length = length.lines().next().unwrap().parse().unwrap();
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    (head, String::from_utf8(body).unwrap())
}

/// Starts a collector that sends each of these responses to one request.
fn collector(responses: &[&'static str]) -> (String, Receiver<(String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let responses = responses.to_vec();
    let (sender, requests) = channel();
    thread::spawn(move || {
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            sender.send(read_request(&stream)).unwrap();
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    (url, requests)
}

/// Returns the destination for a URL.
fn destination(url: &str) -> Destination {
    let settings = ExporterSettings::from_environment(|name| match name {
        "OTEL_EXPORTER_OTLP_ENDPOINT" => Some(url.into()),
        "OTEL_EXPORTER_OTLP_TIMEOUT" => Some("1000".into()),
        _ => None,
    });
    let settings = settings.unwrap().unwrap();
    let address = match &settings.endpoint {
        crate::endpoint::Endpoint::Http { host, port, .. } => {
            Address::Tcp(vec![format!("{host}:{port}").parse().unwrap()])
        }
        crate::endpoint::Endpoint::Socket(path) | crate::endpoint::Endpoint::File(path) => {
            Address::Unix(path.clone())
        }
    };
    let headers = vec![("x-scope-orgid".to_owned(), "a b".to_owned())];
    Destination::collector(&settings, &headers, address)
}

#[test]
fn a_batch_is_a_request_to_the_collector() {
    let (url, requests) = collector(&["HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"]);
    destination(&url).deliver(b"{\"a\":1}").unwrap();
    let (head, body) = requests.recv().unwrap();
    assert!(head.starts_with("POST /v1/traces HTTP/1.1\r\nHost: 127.0.0.1:"));
    assert!(head.contains("\r\nContent-Type: application/json\r\n"));
    assert!(head.contains("\r\nx-scope-orgid: a b\r\n"));
    assert_eq!(body, "{\"a\":1}");
}

#[test]
fn a_collector_can_listen_on_a_unix_socket() {
    let path = env::temp_dir().join(format!("kiln-otlp-{}", process::id()));
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&stream);
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        request
    });
    let sent = destination(&format!("unix://{}", path.display())).deliver(b"{}");
    fs::remove_file(&path).unwrap();
    sent.unwrap();
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("POST /v1/traces HTTP/1.1\r\nHost: localhost\r\n"));
    assert_eq!(body, "{}");
}

#[test]
fn only_a_temporary_failure_leads_to_a_repetition() {
    for response in [
        "HTTP/1.1 503 Service Unavailable\r\n\r\n",
        "HTTP/1.1 504 Gateway Timeout\r\n\r\n",
        // The collector closes the connection within the response.
        "HTTP/1.1 200",
    ] {
        let (url, requests) = collector(&[response, "HTTP/1.1 200 OK\r\n\r\n"]);
        destination(&url).deliver(b"{}").unwrap();
        assert_eq!(requests.iter().count(), 2, "{response}");
    }

    for (response, message) in [
        ("HTTP/1.1 400 Bad Request\r\n\r\n", "status 400"),
        ("HTTP/2 what\r\n\r\n", "not valid HTTP"),
    ] {
        let (url, requests) = collector(&[response, "HTTP/1.1 200 OK\r\n\r\n"]);
        let error = destination(&url).deliver(b"{}").unwrap_err().to_string();
        assert!(error.contains(message), "{error}");
        assert_eq!(requests.try_iter().count(), 1);
    }
}

#[test]
fn the_reason_for_the_refusal_of_a_large_batch_is_reported() {
    let path = env::temp_dir().join(format!("kiln-otlp-large-{}", process::id()));
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // The collector reads only the start of the request.
        stream.read_exact(&mut [0; 100]).unwrap();
        let response = b"HTTP/1.1 413 Content Too Large\r\n\r\n";
        stream.write_all(response).unwrap();
    });
    let body = vec![b' '; 4 << 20];
    let sent = destination(&format!("unix://{}", path.display())).deliver(&body);
    fs::remove_file(&path).unwrap();
    server.join().unwrap();
    let error = sent.unwrap_err();
    assert!(matches!(error, DeliveryError::Refused(413)), "{error}");
}

#[test]
fn an_absent_or_silent_collector_delays_a_batch_only_until_the_time_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let started = Instant::now();
    destination(&url).deliver(b"{}").unwrap_err();
    drop(listener);
    destination(&url).deliver(b"{}").unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(4));
}

/// A file on a file system with this much space.
struct Limited {
    /// The content.
    content: Vec<u8>,
    /// The space, in bytes.
    space: usize,
}

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = bytes.len().min(self.space);
        if count == 0 {
            return Err(ErrorKind::StorageFull.into());
        }
        self.space -= count;
        self.content.extend_from_slice(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_line_after_an_incomplete_one_is_separate() {
    let content = Vec::new();
    let mut file = LineFile::new(Limited { content, space: 7 });
    file.append(b"one").unwrap();
    // The first attempt writes a part, and the second one nothing.
    for _ in 0..2 {
        let error = file.append(b"second").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);
    }
    file.file.space = 100;
    file.append(b"third").unwrap();
    file.append(b"fourth").unwrap();
    assert_eq!(file.file.content, b"one\nsec\nthird\nfourth\n");
}
