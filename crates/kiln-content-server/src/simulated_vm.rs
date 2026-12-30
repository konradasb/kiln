//! The client end of a connection, for tests that send arbitrary packets.

use std::fs::File;
use std::marker::PhantomData;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use kiln_message_socket::MAX_MESSAGE_SIZE;
use kiln_unix_socket::{receive_with_files, send_with_files};
use rustix::event::PollFlags;
use rustix::net::{AddressFamily, Shutdown, SocketFlags, SocketType, shutdown, socketpair};
use serde::de::DeserializeOwned;

use crate::ServerError;
use crate::gate::LIMIT;
use crate::signal::wait;

/// A VM that receives messages of this type.
#[derive(Debug)]
pub(crate) struct SimulatedVm<Message> {
    /// The connection.
    socket: OwnedFd,
    /// The result of the server.
    result: Receiver<Result<(), ServerError>>,
    /// The type of the received messages.
    messages: PhantomData<fn() -> Message>,
}

impl<Message: DeserializeOwned> SimulatedVm<Message> {
    /// Runs this server for a VM that has not sent a message.
    pub(crate) fn connect(
        serve: impl FnOnce(OwnedFd) -> Result<(), ServerError> + Send + 'static,
    ) -> Self {
        let flags = SocketFlags::CLOEXEC;
        let pair = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None);
        let (socket, server) = pair.unwrap();
        let (sender, result) = channel();
        thread::spawn(move || sender.send(serve(server)));
        Self {
            socket,
            result,
            messages: PhantomData,
        }
    }

    /// Sends a packet. The server may have closed the connection.
    pub(crate) fn say(&self, packet: impl AsRef<[u8]>) {
        self.say_with_files(packet, &[]);
    }

    /// Sends a packet with files. The server may have closed the connection.
    pub(crate) fn say_with_files(&self, packet: impl AsRef<[u8]>, files: &[BorrowedFd<'_>]) {
        let _ = send_with_files(&self.socket, packet.as_ref(), files);
    }

    /// Requests a range.
    pub(crate) fn want(&self, position: u64, size: u64) {
        self.say(format!(
            r#"{{"want":{{"position":{position},"size":{size}}}}}"#
        ));
    }

    /// Returns whether a packet or the end of the connection arrives within this time.
    fn has_event(&self, time: Duration) -> bool {
        let events = [(self.socket.as_fd(), PollFlags::IN)];
        let deadline = Instant::now() + time;
        wait(events, Some(deadline)).unwrap().is_some()
    }

    /// Waits for a message and its file. Returns `None` at the end of the connection.
    pub(crate) fn hear_or_end(&self) -> Option<(Message, Option<File>)> {
        assert!(self.has_event(LIMIT), "the server sent no message");
        let (mut packet, mut files) = (vec![0; MAX_MESSAGE_SIZE], Vec::new());
        let mut receive = || receive_with_files(&self.socket, &mut packet, &mut files);
        // Linux reports first that the server has not read all packets, and then its last ones.
        let size = receive().or_else(|_| receive()).unwrap();
        assert!(files.len() <= 1);
        let message = (size > 0).then(|| serde_json::from_slice(&packet[..size]).unwrap())?;
        Some((message, files.pop().map(File::from)))
    }

    /// Waits for a message and its file.
    pub(crate) fn hear_with_file(&self) -> (Message, Option<File>) {
        self.hear_or_end().unwrap()
    }

    /// Waits for a message.
    pub(crate) fn hear(&self) -> Message {
        self.hear_with_file().0
    }

    /// Checks that the server sends nothing.
    pub(crate) fn hear_nothing(&self) {
        assert!(!self.has_event(Duration::from_millis(20)));
    }

    /// Sends no further messages.
    pub(crate) fn disconnect(&self) {
        shutdown(&self.socket, Shutdown::Write).unwrap();
    }

    /// Waits until the server has finished, and returns its result.
    pub(crate) fn end(&self) -> Result<(), ServerError> {
        self.result.recv_timeout(LIMIT).unwrap()
    }
}
