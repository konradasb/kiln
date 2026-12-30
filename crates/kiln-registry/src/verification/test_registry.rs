//! An HTTP server in the test process, whose responses a test chooses.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use kiln_oci_image::Digest;
use kiln_oci_image::verification::MemoryImage;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

/// A request that the server has received.
#[derive(Clone, Debug)]
pub struct TestRequest {
    /// The method.
    pub method: String,
    /// The path and the query.
    pub target: String,
    /// The headers, with names in lower case.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: String,
}

impl TestRequest {
    /// Returns a header.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(other, _)| other == name);
        found.map(|(_, value)| value.as_str())
    }
}

/// A response of the server.
#[derive(Clone, Debug, Default)]
pub struct TestResponse {
    /// The status code.
    pub status: u16,
    /// The headers. The server adds the length, unless the body has another transfer encoding.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
    /// The number of bytes of the body after which the server closes the connection.
    pub sent: Option<usize>,
}

impl TestResponse {
    /// Returns a response.
    #[must_use]
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
            ..Self::default()
        }
    }

    /// Adds a header.
    #[must_use]
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// The function that creates the responses.
type Responder = dyn Fn(&TestRequest) -> TestResponse + Send + Sync;

/// The state that the threads of the server share.
struct State {
    /// The function that creates the responses.
    responder: Box<Responder>,
    /// All requests so far.
    requests: Mutex<Vec<TestRequest>>,
    /// The configuration for TLS. Without it, the server uses HTTP.
    tls: Option<Arc<ServerConfig>>,
}

/// A server on a port of the loopback address. Its threads run until the end of the process.
pub struct TestRegistry {
    /// The address.
    address: SocketAddr,
    /// The shared state.
    state: Arc<State>,
}

impl TestRegistry {
    /// Starts a server without TLS.
    #[must_use]
    pub fn start(responder: impl Fn(&TestRequest) -> TestResponse + Send + Sync + 'static) -> Self {
        Self::start_with(None, responder)
    }

    /// Starts a server, with TLS if there is a configuration.
    #[must_use]
    pub fn start_with(
        tls: Option<ServerConfig>,
        responder: impl Fn(&TestRequest) -> TestResponse + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(State {
            responder: Box::new(responder),
            requests: Mutex::default(),
            tls: tls.map(Arc::new),
        });
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for connection in listener.incoming() {
                let state = Arc::clone(&shared);
                // A client can close the connection at any time.
                thread::spawn(move || drop(state.serve(connection.unwrap())));
            }
        });
        Self { address, state }
    }

    /// Returns the host and the port, for the name of an image.
    #[must_use]
    pub fn host(&self) -> String {
        self.address.to_string()
    }

    /// Returns all requests so far.
    #[must_use]
    pub fn requests(&self) -> Vec<TestRequest> {
        self.state.requests.lock().unwrap().clone()
    }

    /// Returns the targets of all requests so far.
    #[must_use]
    pub fn targets(&self) -> Vec<String> {
        let requests = self.requests().into_iter();
        requests.map(|request| request.target).collect()
    }
}

impl State {
    /// Serves a connection.
    fn serve(&self, stream: TcpStream) -> io::Result<()> {
        match &self.tls {
            None => self.answer_all(BufReader::new(stream)),
            Some(config) => {
                let tls = ServerConnection::new(Arc::clone(config)).unwrap();
                self.answer_all(BufReader::new(StreamOwned::new(tls, stream)))
            }
        }
    }

    /// Answers all requests on a connection.
    fn answer_all(&self, mut stream: BufReader<impl Read + Write>) -> io::Result<()> {
        while let Some(request) = read_request(&mut stream)? {
            self.requests.lock().unwrap().push(request.clone());
            let response = (self.responder)(&request);
            let mut head = format!("HTTP/1.1 {} Status\r\n", response.status);
            for (name, value) in &response.headers {
                head.extend([name, ": ", value, "\r\n"]);
            }
            let mut names = response.headers.iter().map(|(name, _)| name.as_str());
            if !names.any(|name| name == "Transfer-Encoding") {
                let length = response.body.len().to_string();
                head.extend(["Content-Length: ", &length, "\r\n"]);
            }
            head.push_str("\r\n");
            let output = stream.get_mut();
            output.write_all(head.as_bytes())?;
            let sent = response.sent.unwrap_or(response.body.len());
            output.write_all(response.body.get(..sent).unwrap())?;
            output.flush()?;
            if response.sent.is_some() {
                break;
            }
        }
        Ok(())
    }
}

/// Reads a request, or nothing at the end of the connection.
fn read_request(stream: &mut impl BufRead) -> io::Result<Option<TestRequest>> {
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        match line.trim_end() {
            "" => break,
            line => lines.push(line.to_owned()),
        }
    }
    let mut start = lines.first().unwrap().split(' ');
    let mut request = TestRequest {
        method: start.next().unwrap().to_owned(),
        target: start.next().unwrap().to_owned(),
        headers: lines
            .iter()
            .skip(1)
            .map(|line| line.split_once(": ").unwrap())
            .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
            .collect(),
        body: String::new(),
    };
    let length = request.header("content-length").map(str::parse);
    let mut body = stream.take(length.transpose().unwrap().unwrap_or(0));
    body.read_to_string(&mut request.body)?;
    Ok(Some(request))
}

/// Answers a request for an image that has the tag `1` in the repository `app`. Supports ranges.
#[must_use]
pub fn serve_image(image: &MemoryImage, request: &TestRequest) -> TestResponse {
    let manifest = Digest::of(&image.manifest).to_string();
    let path = request.target.strip_prefix("/v2/app/").unwrap_or_default();
    let content = match path.split_once('/') {
        Some(("manifests", name)) if name == "1" || name == manifest => Some(&image.manifest),
        Some((_, digest)) => {
            let digest = digest.parse().ok();
            digest.and_then(|digest: Digest| image.blobs.get(&digest))
        }
        None => None,
    };
    let Some(content) = content else {
        let error = r#"{"errors":[{"code":"MANIFEST_UNKNOWN","message":"manifest unknown"}]}"#;
        return TestResponse::new(404, error);
    };
    let range = request.header("range").map(|range| {
        let start = range.strip_prefix("bytes=").unwrap();
        let start: usize = start.strip_suffix('-').unwrap().parse().unwrap();
        (start, content.get(start..).unwrap())
    });
    match range {
        Some((start, rest)) => {
            let size = content.len();
            let range = format!("bytes {start}-{}/{size}", size.saturating_sub(1));
            TestResponse::new(206, rest).with("Content-Range", &range)
        }
        None => TestResponse::new(200, content.clone()),
    }
}
