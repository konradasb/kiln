//! The client and its requests.

mod device_removal;
mod devices;
mod disk_layers;
mod dumps;
mod forks;
mod guests;
mod migrations;
mod output_stream;
mod requests;
mod snapshots;

pub use migrations::MigrationOptions;
pub(crate) use requests::read;

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

use kiln_api::{
    BalloonStatus, CONSOLE_PROTOCOL, CreateVm, DEBUGGER_PROTOCOL, ReclaimedMemory, UpdateVm,
    Version, Vm, VmList,
};
use kiln_trace::TraceContext;
use kiln_units::ByteSize;
use kiln_unix_socket::duplicate_descriptor;

use crate::endpoint::Endpoint;
#[cfg(feature = "tls")]
use crate::endpoint::RemoteHost;
use crate::launch::{self, LaunchId, launch};
#[cfg(feature = "tls")]
use crate::{ClientCredentials, RemoteError, TokenCredentials};
use crate::{Error, Events, LaunchError};
use requests::{path_of, to_json};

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
    /// The ID of the process, if this client has started it.
    launch_id: Option<LaunchId>,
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
    /// All requests work as on the same host, except those that pass open files: a fork, a
    /// migration, a working set, the addition of devices, the merge of disk layers, and paths such
    /// as `/dev/fd/5`. These fail with [`Error::FilesNotSent`]. Paths in a spec refer to the other
    /// host. The directory of [`create_snapshot`](Self::create_snapshot) is on this host.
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

    /// Returns a client for an endpoint, without limits.
    fn at(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            timeout: None,
            cancellation: None,
            trace_header: String::new(),
            launch_id: None,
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
    /// snapshot. A cancelled migration leaves the VM at the source. [`Self::migrate`] returns
    /// another result if the cancellation was too late. The effect of other requests is unknown, as
    /// after a timeout.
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
    /// The process ends when its VM is [deleted](Self::delete), or with [`kill`](Self::kill). It is
    /// not killed when the returned [`Child`] is dropped.
    ///
    /// # Errors
    ///
    /// Fails if the program cannot be started or does not become ready, or if another process
    /// serves at the socket. A killed process has 500 ms to release it.
    pub fn launch(command: &mut Command, socket: &Path) -> Result<(Self, Child), LaunchError> {
        let (process, id) = launch(command, socket)?;
        let client = Self {
            launch_id: Some(id),
            ..Self::new(socket)
        };
        Ok((client, process))
    }

    /// Kills the process that [`launch`](Self::launch) has returned with this client, together with
    /// its VM, and waits until the process has ended.
    ///
    /// The program of the launch can be a wrapper that runs Kiln in another process, such as
    /// `sudo` or a shell script. [`Child::kill`] kills only the wrapper, and the VM continues to
    /// run. This method then deletes the VM over the API, and kills the wrapper if it has not ended
    /// after 1 s. A process of Kiln that has no VM yet only ends if the wrapper passes SIGTERM on.
    ///
    /// # Errors
    ///
    /// Fails if the exit status of the process is not available.
    pub fn kill(&self, process: &mut Child) -> io::Result<()> {
        if let Some(id) = &self.launch_id {
            return launch::kill(self, id, process);
        }
        // The kill fails if the process has already ended.
        let _ = process.kill();
        process.wait().map(drop)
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
        if self.is_remote() && !descriptors.is_empty() {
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
        let console = self.upgrade("GET", &path, CONSOLE_PROTOCOL, &[])?;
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
        let debugger = self.upgrade("GET", &path, DEBUGGER_PROTOCOL, &[])?;
        debugger.into_unix_stream().map_err(Error::of_connection)
    }

    /// Returns the past events of a VM, followed by new events as they occur. With `after`, only
    /// events with a higher number are returned. The time limit of the client applies only until
    /// the response.
    ///
    /// After the end of a connection, the iterator connects again and continues after the last
    /// event. [`Events`] describes when it ends. A server with too many event streams refuses
    /// another one with [`ErrorCode::HostExhausted`](crate::ErrorCode::HostExhausted). The client
    /// then repeats the request up to four times within two seconds.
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
    /// Fails if the VM does not exist, or if the server still has too many event streams.
    pub fn events(&self, name: &str, after: Option<u64>) -> Result<Events, Error> {
        Events::open(self.clone(), name, after)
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
}

#[cfg(test)]
mod tests;
