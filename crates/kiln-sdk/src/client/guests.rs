//! Connections to programs in a guest over the API.

use std::os::unix::net::UnixStream;
use std::time::Duration;

use kiln_api::VSOCK_PROTOCOL;

use super::Client;
use super::requests::path_of;
use crate::endpoint::Connection;
use crate::vsock::GuestVsock;
use crate::{Error, GuestAgent, VsockError};

impl Client {
    /// Connects to a vsock port of a guest, like [`connect_to_guest`](crate::connect_to_guest). The
    /// VM can be on another host, because the connection uses the API instead of the vsock socket.
    ///
    /// While no program listens on the port, the function retries until `timeout` expires. The time
    /// limit of the client does not apply, and the established connection has none.
    ///
    /// ```no_run
    /// use std::io::Write;
    /// use std::time::Duration;
    ///
    /// let client = kiln_sdk::Client::new("/run/web.sock");
    /// let mut program = client.connect_to_guest("web", 1024, Duration::from_secs(5))?;
    /// writeln!(program, "hello")?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist, has stopped or has no vsock device, or if there is no
    /// connection within the timeout.
    pub fn connect_to_guest(
        &self,
        name: &str,
        port: u32,
        timeout: Duration,
    ) -> Result<UnixStream, VsockError> {
        self.vsock(name).connect(port, timeout)
    }

    /// Returns the guest agent of a VM, which can be on another host. This does not connect yet.
    ///
    /// ```no_run
    /// use kiln_sdk::{Client, GuestCommand};
    ///
    /// let agent = Client::new("/run/web.sock").guest_agent("web");
    /// let result = agent.run(&GuestCommand {
    ///     program: "uptime".to_owned(),
    ///     ..GuestCommand::default()
    /// })?;
    /// println!("{}", String::from_utf8_lossy(&result.output));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn guest_agent(&self, name: &str) -> GuestAgent {
        GuestAgent::of(self.vsock(name))
    }

    /// Returns the vsock of a VM.
    fn vsock(&self, name: &str) -> GuestVsock {
        GuestVsock::Api {
            client: self.clone(),
            vm: name.to_owned(),
        }
    }

    /// Opens a connection with the protocol of the vsock socket, within a time limit that remains
    /// in force.
    pub(crate) fn open_vsock(
        &self,
        name: &str,
        timeout: Option<Duration>,
    ) -> Result<Connection, Error> {
        let client = Self {
            timeout,
            ..self.clone()
        };
        let path = format!("{}/vsock", path_of(name));
        client.upgrade("GET", &path, VSOCK_PROTOCOL, &[])
    }
}
