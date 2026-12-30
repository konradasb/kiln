//! Exchange of requests and responses, and the conversion of their documents.

use std::fmt::Write;
use std::os::fd::BorrowedFd;

use kiln_api::Vm;
use kiln_spec::UnknownFields;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::Client;
use crate::Error;
use crate::endpoint::Connection;
use crate::exchange::{Body, CLOSE, Request, Response, exchange, open_stream};
use crate::timed_stream::{Limits, deadline_after};

impl Client {
    /// Returns the limits of a request that starts now.
    fn limits(&self) -> Limits {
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

    /// Sends a request whose response is a stream or a switch to another protocol, and returns its
    /// body. The time limit still applies to it.
    pub(super) fn open_stream(
        &self,
        method: &'static str,
        path: &str,
        headers: &str,
        body: &[u8],
    ) -> Result<Body<Connection>, Error> {
        let request = Request {
            method,
            path,
            headers: &format!("{headers}{}", self.trace_header),
            body,
            files: &[],
        };
        match open_stream(&self.endpoint, self.limits(), &request)? {
            Ok(stream) => Ok(stream),
            Err(response) => Err(error_in(&response)),
        }
    }

    /// Switches a new connection to another protocol, and returns it. The time limit still applies
    /// to it.
    pub(super) fn upgrade(&self, path: &str, protocol: &str) -> Result<Connection, Error> {
        let stream = self.open_stream("GET", path, &upgrade_to(protocol), &[])?;
        Ok(stream.into_connection())
    }

    /// Sends a request with open files, and returns the response unless it is a problem.
    pub(super) fn send_with_files(
        &self,
        method: &'static str,
        path: &str,
        body: &[u8],
        files: &[BorrowedFd<'_>],
    ) -> Result<Response, Error> {
        let request = Request {
            method,
            path,
            headers: &format!("{CLOSE}{}", self.trace_header),
            body,
            files,
        };
        let response = exchange(&self.endpoint, self.limits(), &request)?;
        if (200..300).contains(&response.status) {
            return Ok(response);
        }
        Err(error_in(&response))
    }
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

/// Returns the headers of a request that switches the connection to another protocol.
pub(super) fn upgrade_to(protocol: &str) -> String {
    format!("Connection: Upgrade\r\nUpgrade: {protocol}\r\n")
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
