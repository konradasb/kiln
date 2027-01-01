//! The sockets between a server and its VM, on the side of the server.
//!
//! The server normally exits when the other end of its socket is closed. This end can outlive the
//! VM, because a message to a server can contain any open file. A server therefore also watches a
//! file that reports the end of the VMs.
//!
//! Waiting for two files takes an additional system call for each request. The kernel instead
//! interrupts a wait for the socket after [`TIMEOUT`], and only then does the server wait for both
//! files. It sleeps until an event of either file.

use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::BorrowedFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::retry_on_intr;

/// The maximum duration of a wait for the socket alone.
const TIMEOUT: Duration = Duration::from_secs(1);

/// A socket to a VM. Its operations wait until the VM has sent or received data. If a file reports
/// the end of the VMs, they then fail with [`ErrorKind::ConnectionAborted`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct VmSocket<'a> {
    /// The socket.
    socket: &'a UnixStream,
    /// Becomes readable when all VMs that can use the server have ended.
    end_of_vms: Option<BorrowedFd<'a>>,
}

impl<'a> VmSocket<'a> {
    /// Returns the socket to a VM, whose end `end_of_vms` reports.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses to set a timeout.
    pub(crate) fn new(
        socket: &'a UnixStream,
        end_of_vms: Option<BorrowedFd<'a>>,
    ) -> io::Result<Self> {
        if end_of_vms.is_some() {
            socket.set_read_timeout(Some(TIMEOUT))?;
            socket.set_write_timeout(Some(TIMEOUT))?;
        }
        Ok(Self { socket, end_of_vms })
    }

    /// Receives data with a function that reads from the socket.
    ///
    /// # Errors
    ///
    /// Fails like the function, or if the VMs have ended.
    pub(crate) fn receive(
        self,
        receive: impl FnMut(&UnixStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        self.exchange(PollFlags::IN, receive)
    }

    /// Sends data with a function that writes to the socket.
    ///
    /// # Errors
    ///
    /// Fails like the function, or if the VMs have ended.
    pub(crate) fn send(
        self,
        send: impl FnMut(&UnixStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        self.exchange(PollFlags::OUT, send)
    }

    /// Repeats a function until it transfers data or fails for another reason than a timeout.
    fn exchange(
        self,
        event: PollFlags,
        mut transfer: impl FnMut(&UnixStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            match (transfer(self.socket), self.end_of_vms) {
                (Err(error), Some(end)) if error.kind() == ErrorKind::WouldBlock => {
                    self.wait(event, end)?;
                }
                (result, _) => return result,
            }
        }
    }

    /// Waits for an event of the socket, or for the end of the VMs. The server still handles all
    /// data that the VM has sent before its end.
    fn wait(self, event: PollFlags, end: BorrowedFd<'_>) -> io::Result<()> {
        let mut files = [
            PollFd::new(self.socket, event),
            PollFd::from_borrowed_fd(end, PollFlags::IN),
        ];
        retry_on_intr(|| poll(&mut files, None))?;
        let [socket, _] = files;
        if socket.revents().is_empty() {
            return Err(io::Error::new(
                ErrorKind::ConnectionAborted,
                "all VMs have ended, but the connection is still open",
            ));
        }
        Ok(())
    }
}

impl Read for VmSocket<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.receive(|mut socket| socket.read(bytes))
    }
}

impl Write for VmSocket<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.send(|mut socket| socket.write(bytes))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{PipeReader, pipe};
    use std::os::fd::AsFd;
    use std::sync::mpsc::channel;
    use std::thread;

    use super::*;

    /// A time limit that a test reaches only after an error.
    const DEADLINE: Duration = Duration::from_secs(30);

    /// Runs an operation with a socket whose far end stays open. Returns its result after the end
    /// of the VMs.
    fn after_end_of_vms(operation: fn(VmSocket<'_>) -> io::Result<()>) -> io::Result<()> {
        let (_far, near) = UnixStream::pair().unwrap();
        let (end, vms): (PipeReader, _) = pipe().unwrap();
        let (sender, result) = channel();
        thread::spawn(move || {
            let socket = VmSocket::new(&near, Some(end.as_fd())).unwrap();
            sender.send(operation(socket)).unwrap();
        });
        // The server waits longer than the timeout while a VM exists.
        result.recv_timeout(2 * TIMEOUT).unwrap_err();
        drop(vms);
        result.recv_timeout(DEADLINE).unwrap()
    }

    #[test]
    fn a_wait_ends_with_the_vms() {
        let receive = |mut socket: VmSocket<'_>| socket.read_exact(&mut [0]);
        // The far end never reads, so its buffer becomes full.
        let send = |mut socket: VmSocket<'_>| loop {
            socket.write_all(&[0; 4096])?;
        };
        for operation in [receive, send] {
            let error = after_end_of_vms(operation).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::ConnectionAborted, "{error}");
        }
    }

    #[test]
    fn data_from_before_the_end_of_the_vms_is_received() {
        let (mut far, near) = UnixStream::pair().unwrap();
        let (end, vms) = pipe().unwrap();
        let mut socket = VmSocket::new(&near, Some(end.as_fd())).unwrap();
        far.write_all(b"last").unwrap();
        drop(vms);
        // Like the operation of a server that has just waited in vain.
        socket.wait(PollFlags::IN, end.as_fd()).unwrap();
        let mut bytes = [0; 4];
        socket.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"last");
        drop(far);
        assert_eq!(socket.read(&mut bytes).unwrap(), 0);
    }

    #[test]
    fn data_arrives_after_a_long_wait() {
        let (mut far, near) = UnixStream::pair().unwrap();
        let (end, _vms) = pipe().unwrap();
        let mut socket = VmSocket::new(&near, Some(end.as_fd())).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                far.write_all(b"fir").unwrap();
                thread::sleep(TIMEOUT * 3 / 2);
                far.write_all(b"st").unwrap();
            });
            let mut bytes = [0; 5];
            socket.read_exact(&mut bytes).unwrap();
            assert_eq!(&bytes, b"first");
        });
    }
}
