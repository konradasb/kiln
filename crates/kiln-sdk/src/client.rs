//! The client and its requests.

mod devices;
mod dumps;
mod forks;
mod guests;
mod migrations;
mod snapshots;

pub use migrations::MigrationOptions;

use std::fmt::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

use kiln_api::{
    BalloonStatus, CONSOLE_PROTOCOL, CreateVm, DEBUGGER_PROTOCOL, ReclaimedMemory, UpdateVm,
    Version, Vm, VmList,
};
use kiln_spec::UnknownFields;
use kiln_trace::TraceContext;
use kiln_units::ByteSize;
use kiln_unix_socket::duplicate_descriptor;
use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(feature = "tls")]
use crate::endpoint::RemoteHost;
use crate::endpoint::{Connection, Endpoint};
use crate::exchange::{Body, CLOSE, Request, Response, exchange, open_stream};
use crate::launch::launch;
use crate::timed_stream::{Limits, deadline_after};
#[cfg(feature = "tls")]
use crate::{ClientCredentials, RemoteError, TokenCredentials};
use crate::{Connector, Error, Events, LaunchError};

/// A client for one `kiln` process, on this host or on another host.
///
/// All requests are idempotent and can be repeated after an error, except snapshots and forks: each
/// such request creates a new snapshot or new children.
#[derive(Clone, Debug)]
pub struct Client {
    /// Address of the API.
    endpoint: Endpoint,
    /// Time limit of a request, if any.
    timeout: Option<Duration>,
    /// A file that is readable after the cancellation of all requests.
    cancellation: Option<Arc<OwnedFd>>,
    /// The header with the trace context of all requests, terminated by CRLF, or an empty text.
    trace_header: String,
}

impl Client {
    /// Returns a client for the process that serves at `socket`. The client opens a new connection
    /// for each request, and none before the first request.
    #[must_use]
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self::at(Endpoint::Socket(socket.into()))
    }

    /// Returns a client for a VM on another host, where `kiln expose` listens at `address`, such as
    /// `10.0.0.2:7443`. The certificate of the host must be valid for the host name or IP address
    /// in `address`.
    ///
    /// The address can also be a URL with a path, such as `https://gateway.example/team`, if a
    /// gateway serves several VMs. The client then sends its requests to paths such as
    /// `/team/v1/vms`. The default port of a URL is 443.
    ///
    /// All requests work as on the same host, except those that pass open files: a fork, a working
    /// set, and paths such as `/dev/fd/5`. These fail with [`Error::FilesNotSent`]. Paths in a spec
    /// refer to the other host. The directory of [`create_snapshot`](Self::create_snapshot) is on
    /// this host.
    ///
    /// ```no_run
    /// use std::path::Path;
    ///
    /// use kiln_sdk::{Client, ClientCredentials, SnapshotOptions};
    ///
    /// let credentials = ClientCredentials {
    ///     certificate: "client.pem".into(),
    ///     key: "client.key".into(),
    ///     host_authority: "clients.pem".into(),
    /// };
    /// let client = Client::remote("10.0.0.2:7443", &credentials)?;
    /// println!("{:?}", client.vm("web")?.state);
    /// client.create_snapshot("web", Path::new("web-1"), &SnapshotOptions::default())?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the address or the credentials are invalid. The first request opens the first
    /// connection.
    #[cfg(feature = "tls")]
    pub fn remote(
        address: impl Into<String>,
        credentials: &ClientCredentials,
    ) -> Result<Self, RemoteError> {
        let host = RemoteHost::new(&address.into(), credentials)?;
        Ok(Self::at(Endpoint::Remote(Arc::new(host))))
    }

    /// Returns a client for VMs behind a gateway that identifies its clients by access tokens.
    /// `address` has the same forms as for [`remote`](Self::remote), and the same requests are
    /// possible.
    ///
    /// The client sends the token with each request, only to the host in `address` and only over
    /// TLS. It never follows a redirection. If the gateway refuses the token, a request fails with
    /// [`Error::AccessDenied`]. A client keeps its token, so create another client for a new one.
    ///
    /// ```no_run
    /// use std::fs;
    ///
    /// use kiln_sdk::{Client, TokenCredentials};
    ///
    /// let credentials = TokenCredentials {
    ///     token: fs::read_to_string("/run/secrets/kiln-token")?,
    ///     host_authority: None,
    /// };
    /// let client = Client::remote_with_token("https://gateway.example/team", &credentials)?;
    /// println!("{:?}", client.vm("web")?.state);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the address or the credentials are invalid. The first request opens the first
    /// connection.
    #[cfg(feature = "tls")]
    pub fn remote_with_token(
        address: impl Into<String>,
        credentials: &TokenCredentials,
    ) -> Result<Self, RemoteError> {
        let host = RemoteHost::with_token(&address.into(), credentials)?;
        Ok(Self::at(Endpoint::Remote(Arc::new(host))))
    }

    /// Returns a client for a VM on another host, whose connections `connector` opens. Each request
    /// has a connection of its own. The same requests are possible as with
    /// [`remote`](Self::remote): all except those that pass open files.
    #[must_use]
    pub fn with_connector(connector: impl Connector + 'static) -> Self {
        Self::at(Endpoint::Custom(Arc::new(connector)))
    }

    /// Returns a client for an endpoint, without limits.
    fn at(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            timeout: None,
            cancellation: None,
            trace_header: String::new(),
        }
    }

    /// Sets a time limit for each request. Without a limit, a request waits until the operation is
    /// complete.
    #[must_use]
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self {
            timeout: Some(timeout),
            ..self
        }
    }

    /// Cancels all requests, current and future, once `cancellation` is readable or its other end
    /// is closed. They fail with [`Error::Cancelled`].
    ///
    /// Suitable files are a pipe, an `eventfd` and a `signalfd`. The client only waits for the file
    /// and never reads from it.
    ///
    /// A cancelled snapshot leaves no files, and the VM resumes at once if it was paused for the
    /// snapshot. The effect of other requests is unknown, as after a timeout. The resolution of a
    /// host name cannot be cancelled.
    ///
    /// ```no_run
    /// use std::io::pipe;
    /// use std::path::Path;
    /// use std::thread;
    /// use std::time::Duration;
    ///
    /// use kiln_sdk::{Client, Error, SnapshotOptions};
    ///
    /// let (cancellation, trigger) = pipe()?;
    /// let client = Client::new("/run/user/1000/kiln/vms/web/api.sock");
    /// let client = client.with_cancellation(cancellation);
    /// thread::spawn(move || {
    ///     thread::sleep(Duration::from_secs(1));
    ///     drop(trigger);
    /// });
    /// let saved = client.create_snapshot("web", Path::new("web-1"), &SnapshotOptions::default());
    /// if let Err(Error::Cancelled) = saved {
    ///     println!("the snapshot takes too long");
    /// }
    /// # Ok::<(), std::io::Error>(())
    /// ```
    #[must_use]
    pub fn with_cancellation(self, cancellation: impl Into<OwnedFd>) -> Self {
        Self {
            cancellation: Some(Arc::new(cancellation.into())),
            ..self
        }
    }

    /// Adds all requests to a trace of OpenTelemetry. `traceparent` is the context of the current
    /// span, in the format of [W3C Trace Context](https://www.w3.org/TR/trace-context/). An invalid
    /// value has no effect, as the specification requires.
    ///
    /// The spans of Kiln are children of this span if the export of traces is
    /// [configured](https://github.com/konradasb/kiln/blob/main/docs/tracing.md) in the environment
    /// of the `kiln` process.
    ///
    /// ```
    /// let client = kiln_sdk::Client::new("/run/web.sock");
    /// let span = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    /// let traced = client.clone().with_trace_context(span);
    /// ```
    #[must_use]
    pub fn with_trace_context(self, traceparent: &str) -> Self {
        let context = TraceContext::parse(traceparent);
        let header = context.map(|context| format!("traceparent: {context}\r\n"));
        Self {
            trace_header: header.unwrap_or_default(),
            ..self
        }
    }

    /// Starts a `kiln` process that serves at `socket`, waits until it is ready and returns a
    /// client for it.
    ///
    /// `command` contains the program, such as `Command::new("kiln")`, and the desired environment
    /// of the process: files, variables or a user. This function adds the arguments.
    ///
    /// The process ends when its VM is [deleted](Self::delete). It is not killed when the returned
    /// [`Child`] is dropped.
    ///
    /// # Errors
    ///
    /// Fails if the program cannot be started or does not become ready, or if another process
    /// already serves at the socket.
    pub fn launch(command: &mut Command, socket: &Path) -> Result<(Self, Child), LaunchError> {
        let process = launch(command, socket)?;
        Ok((Self::new(socket), process))
    }

    /// Returns the socket, or `None` if the VM is on another host.
    #[must_use]
    pub fn socket(&self) -> Option<&Path> {
        self.endpoint.socket()
    }

    /// Creates a VM, and starts it if [`CreateVm`] requests this. All paths in the request must be
    /// absolute.
    ///
    /// A path such as `/dev/fd/5`, also as the `tap` of a network card, refers to file descriptor 5
    /// of the calling process. Kiln receives the open file, and needs no permission to open it. A
    /// layer of a disk can also be a file in an open directory, such as `/dev/fd/5/base.layer`.
    ///
    /// # Errors
    ///
    /// Fails if the spec is invalid, if the process already has another VM, or if the request names
    /// a file descriptor that is not open.
    pub fn create(&self, request: &CreateVm) -> Result<Vm, Error> {
        let descriptors = request.descriptors();
        if self.socket().is_none() && !descriptors.is_empty() {
            return Err(Error::FilesNotSent);
        }
        let files = descriptors.into_iter().map(|number| {
            let file = duplicate_descriptor(number);
            file.map_err(|source| Error::Descriptor { number, source })
        });
        let files: Vec<_> = files.collect::<Result<_, _>>()?;
        let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
        let response = self.send_with_files("POST", "/v1/vms", &to_json(request)?, &files)?;
        read(&response.body)
    }

    /// Returns all VMs of the process, which are at most one.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails.
    pub fn vms(&self) -> Result<Vec<Vm>, Error> {
        let list: VmList = self.request("GET", "/v1/vms", &[])?;
        Ok(list.vms)
    }

    /// Returns the VM with this name.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist.
    pub fn vm(&self, name: &str) -> Result<Vm, Error> {
        self.request("GET", &path_of(name), &[])
    }

    /// Starts a created or stopped VM.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if it cannot be started.
    pub fn start(&self, name: &str) -> Result<Vm, Error> {
        self.act(name, "start")
    }

    /// Presses the power button of a VM. The guest may shut down later or ignore the button.
    /// [`Client::vm`] reports when the VM has stopped.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if it is neither running nor stopped.
    pub fn shut_down(&self, name: &str) -> Result<Vm, Error> {
        self.act(name, "shutdown")
    }

    /// Stops a VM immediately, without a shutdown of the guest. The VM continues to exist in the
    /// stopped state.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist.
    pub fn stop(&self, name: &str) -> Result<Vm, Error> {
        self.act(name, "stop")
    }

    /// Pauses a running VM. Requests of the guest to its devices are completed first.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if it is not running.
    pub fn pause(&self, name: &str) -> Result<Vm, Error> {
        self.act(name, "pause")
    }

    /// Resumes a paused VM.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if it is not paused.
    pub fn resume(&self, name: &str) -> Result<Vm, Error> {
        self.act(name, "resume")
    }

    /// Changes a VM. Fields that `update` omits remain unchanged. Only the deadline of a stopped VM
    /// can change.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if the change is not possible.
    pub fn update(&self, name: &str, update: &UpdateVm) -> Result<Vm, Error> {
        self.request("PATCH", &path_of(name), &to_json(update)?)
    }

    /// Returns the balloon of a VM and, while the VM is running, the memory statistics of its
    /// guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if it has no balloon.
    pub fn balloon(&self, name: &str) -> Result<BalloonStatus, Error> {
        self.request("GET", &format!("{}/balloon", path_of(name)), &[])
    }

    /// Reclaims all free memory of a guest, for example before a snapshot or a fork. Returns the
    /// amount of freed host memory. The result is zero if the balloon driver of the guest does not
    /// support free page hinting.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if it has no balloon or is not running.
    pub fn reclaim_memory(&self, name: &str) -> Result<ByteSize, Error> {
        let path = format!("{}/balloon/reclaim", path_of(name));
        let reclaimed: ReclaimedMemory = self.request("POST", &path, &[])?;
        Ok(reclaimed.size)
    }

    /// Returns the metrics in the Prometheus text format. The metrics are described in the
    /// [documentation](https://github.com/konradasb/kiln/blob/main/docs/metrics.md).
    ///
    /// # Errors
    ///
    /// Fails if the connection fails.
    pub fn metrics(&self) -> Result<String, Error> {
        let response = self.send("GET", "/v1/metrics", &[])?;
        String::from_utf8(response.body).map_err(|error| Error::InvalidResponse(error.to_string()))
    }

    /// Connects to the serial console of a VM. Reads return the console output of the guest from
    /// now on, and writes are input for the guest. The connection ends with the VM. The time limit
    /// of the client applies only until the connection is established.
    ///
    /// ```no_run
    /// use std::io::{Write, copy, stdout};
    ///
    /// let client = kiln_sdk::Client::new("/run/web.sock");
    /// let mut console = client.console("web")?;
    /// console.write_all(b"uptime\n")?;
    /// copy(&mut console, &mut stdout())?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, or if it has stopped, or its console is disabled.
    pub fn console(&self, name: &str) -> Result<UnixStream, Error> {
        let path = format!("{}/console", path_of(name));
        let console = self.upgrade(&path, CONSOLE_PROTOCOL)?;
        console.into_unix_stream().map_err(Error::of_connection)
    }

    /// Attaches a debugger to the kernel of a guest. The connection carries the remote protocol of
    /// GDB. The VM is paused until the debugger continues it. When the connection is closed, the
    /// guest continues. The time limit of the client applies only until the connection is
    /// established.
    ///
    /// The [documentation](https://github.com/konradasb/kiln/blob/main/docs/debugging.md) describes
    /// the supported functions.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or has stopped, if a snapshot is in progress, or if a
    /// debugger is attached.
    pub fn debugger(&self, name: &str) -> Result<UnixStream, Error> {
        let path = format!("{}/debugger", path_of(name));
        let debugger = self.upgrade(&path, DEBUGGER_PROTOCOL)?;
        debugger.into_unix_stream().map_err(Error::of_connection)
    }

    /// Returns the past events of a VM, followed by new events as they occur. With `after`, only
    /// events with a higher number are returned. The time limit of the client applies only until
    /// the first response.
    ///
    /// ```no_run
    /// use kiln_sdk::Change;
    ///
    /// let client = kiln_sdk::Client::new("/run/web.sock");
    /// for event in client.events("web", None)? {
    ///     if let Change::Stopped { stop } = event?.change {
    ///         println!("stopped: {}", stop.reason);
    ///     }
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist.
    pub fn events(&self, name: &str, after: Option<u64>) -> Result<Events, Error> {
        let path = format!("{}/events", path_of(name));
        let last_id = after.map(|id| format!("Last-Event-ID: {id}\r\n"));
        let headers = last_id.unwrap_or_default();
        let mut events = self.open_stream("GET", &path, &headers, &[])?;
        events.remove_deadline();
        Ok(Events::new(events))
    }

    /// Returns the version of Kiln and its features.
    ///
    /// ```no_run
    /// use kiln_sdk::Feature;
    ///
    /// let client = kiln_sdk::Client::new("/run/web.sock");
    /// if !client.version()?.has(Feature::AutomaticNetwork) {
    ///     println!("a VM requires an existing tap device");
    /// }
    /// # Ok::<(), kiln_sdk::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the connection fails.
    pub fn version(&self) -> Result<Version, Error> {
        self.request("GET", "/v1/version", &[])
    }

    /// Stops and deletes a VM. Its process then ends.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist.
    pub fn delete(&self, name: &str) -> Result<(), Error> {
        self.send("DELETE", &path_of(name), &[]).map(drop)
    }

    /// Returns the limits of a request that starts now.
    fn limits(&self) -> Limits {
        Limits {
            deadline: self.timeout.and_then(deadline_after),
            cancellation: self.cancellation.clone(),
        }
    }

    /// Requests an action on a VM.
    fn act(&self, name: &str, action: &str) -> Result<Vm, Error> {
        self.request("POST", &format!("{}/{action}", path_of(name)), &[])
    }

    /// Sends a request, and returns the document in the response.
    fn request<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: &str,
        body: &[u8],
    ) -> Result<T, Error> {
        read(&self.send(method, path, body)?.body)
    }

    /// Sends a request, and returns the response unless it is a problem.
    fn send(&self, method: &'static str, path: &str, body: &[u8]) -> Result<Response, Error> {
        self.send_with_files(method, path, body, &[])
    }

    /// Sends a request whose response is a stream or a switch to another protocol, and returns its
    /// body. The time limit still applies to it.
    fn open_stream(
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
    fn upgrade(&self, path: &str, protocol: &str) -> Result<Connection, Error> {
        let stream = self.open_stream("GET", path, &upgrade_to(protocol), &[])?;
        Ok(stream.into_connection())
    }

    /// Sends a request with open files, and returns the response unless it is a problem.
    fn send_with_files(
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
fn upgrade_to(protocol: &str) -> String {
    format!("Connection: Upgrade\r\nUpgrade: {protocol}\r\n")
}

/// Serialises a document.
fn to_json(document: &impl Serialize) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(document).map_err(|error| Error::InvalidRequest(error.to_string()))
}

/// Parses a document. Unknown fields are ignored, because a newer Kiln may add fields.
pub(crate) fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    let document = kiln_spec::read_json(body, UnknownFields::Ignore);
    document.map_err(|error| Error::InvalidResponse(error.to_string()))
}

/// Returns the path of a VM in the API.
fn path_of(name: &str) -> String {
    format!("/v1/vms/{}", path_step(name))
}

/// Encodes an untrusted name so that it remains a single path segment.
fn path_step(name: &str) -> String {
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

#[cfg(test)]
mod tests;
