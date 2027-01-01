//! Exchange of requests and responses, and the conversion of their documents.

use std::fmt::Write;
use std::os::fd::BorrowedFd;

use kiln_api::{Problem, Vm};
use kiln_error_codes::ErrorCode;
use kiln_spec::UnknownFields;
use kiln_unix_socket::MAX_PASSED_FILES;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::Client;
use crate::Error;
use crate::endpoint::Connection;
use crate::exchange::{
    Body, CLOSE, Content, Request, Response, exchange, exchange_to_outcome, open_stream,
};
use crate::timed_stream::{Limits, deadline_after};

impl Client {
    /// Returns the limits of a request that starts now.
    pub(crate) fn limits(&self) -> Limits {
        Limits {
            deadline: self.timeout.and_then(deadline_after),
            cancellation: self.cancellation.clone(),
        }
    }

    /// Requests an action on a VM.
    pub(super) fn act(&self, name: &str, action: &str) -> Result<Vm, Error> {
        self.request("POST", &format!("{}/{action}", path_of(name)), &[])
    }

    /// Sends a request, and returns the document in the response.
    pub(super) fn request<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: &str,
        body: &[u8],
    ) -> Result<T, Error> {
        read(&self.send(method, path, body)?.body)
    }

    /// Sends a request, and returns the response unless it is a problem.
    pub(super) fn send(
        &self,
        method: &'static str,
        path: &str,
        body: &[u8],
    ) -> Result<Response, Error> {
        self.send_with_files(method, path, body, &[])
    }

    /// Sends a request whose response is a stream, and returns its body. The time limit still
    /// applies to it.
    pub(super) fn open_stream(
        &self,
        method: &'static str,
        path: &str,
        headers: &str,
        body: &[u8],
    ) -> Result<Body<Connection>, Error> {
        self.open(&Request {
            method,
            path,
            headers: &format!("{headers}{}", self.trace_header),
            body,
            files: &[],
            expected: Content::Stream,
        })
    }

    /// Requests the events of a VM after the one with this number, and returns the body of the
    /// response. The deadline in `limits` applies only until the response.
    pub(crate) fn open_events(
        &self,
        name: &str,
        after: Option<u64>,
        limits: Limits,
    ) -> Result<Body<Connection>, Error> {
        let last_id = after.map(|id| format!("Last-Event-ID: {id}\r\n"));
        let request = Request {
            method: "GET",
            path: &format!("{}/events", path_of(name)),
            headers: &format!("{}{}", last_id.unwrap_or_default(), self.trace_header),
            body: &[],
            files: &[],
            expected: Content::Stream,
        };
        let opened = open_stream(&self.endpoint, limits, &request)?;
        let mut events = opened.map_err(|response| error_in(&response))?;
        events.remove_deadline();
        Ok(events)
    }

    /// Returns whether the VM is on another host.
    pub(crate) fn is_remote(&self) -> bool {
        self.endpoint.socket().is_none()
    }

    /// Checks that the VM is on this host, for a request that sends open files.
    pub(super) fn check_local(&self) -> Result<(), Error> {
        if self.is_remote() {
            return Err(Error::FilesNotSent);
        }
        Ok(())
    }

    /// Switches a new connection to another protocol, and returns it. The time limit still applies
    /// to it.
    pub(super) fn upgrade(
        &self,
        method: &'static str,
        path: &str,
        protocol: &str,
        body: &[u8],
    ) -> Result<Connection, Error> {
        let trace = &self.trace_header;
        let opened = self.open(&Request {
            method,
            path,
            headers: &format!("Connection: Upgrade\r\nUpgrade: {protocol}\r\n{trace}"),
            body,
            files: &[],
            expected: Content::OtherProtocol,
        })?;
        Ok(opened.into_connection())
    }

    /// Sends a request whose response is not a document, and returns its body.
    fn open(&self, request: &Request<'_>) -> Result<Body<Connection>, Error> {
        match open_stream(&self.endpoint, self.limits(), request)? {
            Ok(stream) => Ok(stream),
            Err(response) => Err(error_in(&response)),
        }
    }

    /// Sends a request with open files, and returns the response unless it is a problem.
    pub(super) fn send_with_files(
        &self,
        method: &'static str,
        path: &str,
        body: &[u8],
        files: &[BorrowedFd<'_>],
    ) -> Result<Response, Error> {
        check_file_count(files.len())?;
        let request = Request {
            method,
            path,
            headers: &format!("{CLOSE}{}", self.trace_header),
            body,
            files,
            expected: Content::Document,
        };
        success(exchange(&self.endpoint, self.limits(), &request)?)
    }

    /// Requests a migration over this connection. If the client cancels the request, or if its time
    /// limit ends, the result is still that of the migration once the VM has been released.
    pub(super) fn send_migration(
        &self,
        path: &str,
        body: &[u8],
        connection: BorrowedFd<'_>,
    ) -> Result<Response, Error> {
        let request = Request {
            method: "POST",
            path,
            headers: &format!("{CLOSE}{}", self.trace_header),
            body,
            files: &[connection],
            expected: Content::Document,
        };
        let was_cancelled = |response: &Response| {
            response.status >= 300
                && error_in(response).code() == Some(ErrorCode::MigrationInterrupted)
        };
        let limits = self.limits();
        success(exchange_to_outcome(
            &self.endpoint,
            limits,
            &request,
            was_cancelled,
            unknown_outcome,
        )?)
    }
}

/// Returns the error for a source that has not responded to the cancellation of a migration, which
/// had this cause.
fn unknown_outcome(cause: &Error) -> Error {
    let detail =
        format!("{cause}, and the source did not respond to the cancellation of the migration");
    let problem = Problem::new(ErrorCode::MigrationOutcomeUnknown, detail);
    Error::Problem(Box::new(problem))
}

/// Returns a response unless it is a problem.
fn success(response: Response) -> Result<Response, Error> {
    if (200..300).contains(&response.status) {
        Ok(response)
    } else {
        Err(error_in(&response))
    }
}

/// Checks that this number of open files fits into a request. A request that creates files calls
/// this before, because the number can come from the process of a VM.
pub(super) fn check_file_count(count: usize) -> Result<(), Error> {
    if count <= MAX_PASSED_FILES {
        return Ok(());
    }
    Err(Error::InvalidRequest(format!(
        "{count} open files exceed the limit of {MAX_PASSED_FILES}"
    )))
}

/// Returns the error in the response to a request that failed.
fn error_in(response: &Response) -> Error {
    let status = response.status;
    // Only a gateway sends this status. Its text is not in the error, because it could repeat the
    // access token.
    if status == 401 {
        return Error::AccessDenied;
    }
    match read(&response.body) {
        Ok(problem) => Error::Problem(problem),
        // A gateway that cannot reach the VM may send a page for a browser.
        Err(_) => Error::InvalidResponse(format!("HTTP status {status} without a Kiln error")),
    }
}

/// Serialises a document.
pub(super) fn to_json(document: &impl Serialize) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(document).map_err(|error| Error::InvalidRequest(error.to_string()))
}

/// Parses a document. Unknown fields are ignored, because a newer Kiln may add fields.
pub(crate) fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    let document = kiln_spec::read_json(body, UnknownFields::Ignore);
    document.map_err(|error| Error::InvalidResponse(error.to_string()))
}

/// Returns the path of a VM in the API.
pub(super) fn path_of(name: &str) -> String {
    format!("/v1/vms/{}", path_step(name))
}

/// Encodes an untrusted name so that it remains a single path segment.
pub(super) fn path_step(name: &str) -> String {
    let mut path = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.".contains(&byte) {
            path.push(byte.into());
        } else {
            // Writing to a string cannot fail.
            let _ = write!(path, "%{byte:02X}");
        }
    }
    path
}
