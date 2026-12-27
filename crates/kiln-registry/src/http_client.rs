//! A client that sends one request at a time, and uses a connection for several requests.

use std::io::{self, BufReader, ErrorKind, Read, Write};

use crate::authorization::Authorization;
use crate::connection::{Connection, ConnectionSetup};
use crate::error::Failure;
use crate::response::Response;
use crate::url::{Origin, Url};

/// The name of the program for the servers.
const USER_AGENT: &str = concat!("kiln/", env!("CARGO_PKG_VERSION"));

/// The capacity of the buffer for a response, in bytes. A TLS record has at most 16 KiB.
const BUFFER_SIZE: usize = 16 << 10;

/// The maximum number of unread bytes after which a connection is worth keeping.
const MAX_DISCARDED: u64 = 64 << 10;

/// A request.
#[derive(Clone, Debug)]
pub(crate) struct Request<'content> {
    /// The URL.
    pub(crate) url: Url,
    /// The secret for the server.
    pub(crate) authorization: Option<&'content Authorization>,
    /// Further headers.
    pub(crate) headers: Vec<(&'static str, String)>,
    /// The body with parameters of a form. Without it, the method is `GET`, and otherwise `POST`.
    pub(crate) form: Option<String>,
}

impl Request<'_> {
    /// Returns a `GET` request without a secret.
    pub(crate) fn get(url: Url) -> Self {
        Self {
            url,
            authorization: None,
            headers: Vec::new(),
            form: None,
        }
    }

    /// Returns the bytes for the connection.
    fn encoded(&self) -> String {
        let method = if self.form.is_some() { "POST" } else { "GET" };
        let Url { origin, target } = &self.url;
        let mut text = format!("{method} {target} HTTP/1.1\r\n");
        let mut add = |name: &str, value: &str| {
            for part in [name, ": ", value, "\r\n"] {
                text.push_str(part);
            }
        };
        add("Host", &origin.to_string());
        add("User-Agent", USER_AGENT);
        // The digest is that of the content without a further compression.
        add("Accept-Encoding", "identity");
        if let Some(authorization) = self.authorization {
            add("Authorization", authorization.header());
        }
        for (name, value) in &self.headers {
            add(name, value);
        }
        if let Some(form) = &self.form {
            add("Content-Type", "application/x-www-form-urlencoded");
            add("Content-Length", &form.len().to_string());
        }
        text.push_str("\r\n");
        text.push_str(self.form.as_deref().unwrap_or_default());
        text
    }
}

/// The client.
#[derive(Debug)]
pub(crate) struct HttpClient<'setup> {
    /// The way to the servers.
    setup: &'setup ConnectionSetup,
    /// The connection of the last request, if the server has kept it open.
    idle: Option<(Origin, BufReader<Connection>)>,
}

impl<'setup> HttpClient<'setup> {
    /// Returns a client without a connection.
    pub(crate) fn new(setup: &'setup ConnectionSetup) -> Self {
        Self { setup, idle: None }
    }

    /// Sends a request, and reads the head of the response. Does not follow a redirection.
    pub(crate) fn send(&mut self, request: &Request<'_>) -> Result<Response<Connection>, Failure> {
        let origin = &request.url.origin;
        let bytes = request.encoded();
        let idle = self.idle.take().filter(|(other, _)| other == origin);
        if let Some((_, connection)) = idle {
            // The server may have closed the connection in the meantime.
            match exchange(connection, &bytes) {
                Err(error) if error.kind() != ErrorKind::InvalidData => {}
                result => return result.map_err(|error| failure(origin, &error)),
            }
        }
        let connection = Connection::open(origin, self.setup)?;
        let connection = BufReader::with_capacity(BUFFER_SIZE, connection);
        exchange(connection, &bytes).map_err(|error| failure(origin, &error))
    }

    /// Keeps the connection of a response for the next request, unless too much of it is unread.
    pub(crate) fn keep(&mut self, origin: &Origin, mut response: Response<Connection>) {
        let mut rest = (&mut response).take(MAX_DISCARDED);
        if io::copy(&mut rest, &mut io::sink()).is_ok() {
            let connection = response.into_connection();
            self.idle = connection.map(|connection| (origin.clone(), connection));
        }
    }
}

/// Sends a request over a connection.
fn exchange(
    mut connection: BufReader<Connection>,
    request: &str,
) -> io::Result<Response<Connection>> {
    let stream = connection.get_mut();
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    Response::read(connection)
}

/// Returns the failure of a request or of a transfer.
pub(crate) fn failure(origin: &Origin, error: &io::Error) -> Failure {
    let host = origin.to_string();
    match error.kind() {
        ErrorKind::InvalidData => Failure::response(&host, error.to_string()),
        ErrorKind::UnexpectedEof => {
            let error = io::Error::other("the server has closed the connection");
            Failure::interruption(&host, &error)
        }
        _ => Failure::interruption(&host, error),
    }
}
