//! The receiving side of the socket of the server.
//!
//! Most requests are smaller than 200 bytes. The reader therefore receives a header and its payload
//! with one system call, and possibly several requests. The rest of a large payload goes directly
//! to its destination.

use std::io::{self, ErrorKind, Read};
use std::mem;
use std::os::fd::OwnedFd;

use kiln_unix_socket::receive_with_available_files;
use zerocopy::FromBytes;

use crate::frame::{FrameHeader, FrameKind};
use crate::vm_socket::VmSocket;

/// The maximum number of bytes that the reader receives in advance.
const SIZE: usize = 4096;

/// The maximum number of files of a frame.
const MAX_FILES: usize = 2;

/// A frame without its payload.
#[derive(Debug)]
pub(crate) struct Frame {
    /// The kind.
    pub(crate) kind: FrameKind,
    /// The size of the reply buffer, or of the saved nodes.
    pub(crate) capacity: usize,
    /// The attached files. If this process has reached its limit of open files, some of them are
    /// missing. The VM then receives an error, because the kernel has closed them.
    pub(crate) files: Vec<OwnedFd>,
}

/// The bytes that have been received, but do not belong to a returned frame.
#[derive(Debug)]
pub(crate) struct FrameReader {
    /// The buffer.
    buffer: Box<[u8; SIZE]>,
    /// The position of the first byte that belongs to no returned frame.
    start: usize,
    /// The position after the last received byte.
    end: usize,
    /// The files that arrived with these bytes. The kernel ends a transfer after a message with
    /// files, so they belong to the last frame that begins in the buffer.
    files: Vec<OwnedFd>,
}

impl FrameReader {
    /// Returns a reader that has received nothing.
    pub(crate) fn new() -> Self {
        Self {
            buffer: Box::new([0; SIZE]),
            start: 0,
            end: 0,
            files: Vec::new(),
        }
    }

    /// Waits for the next frame, and replaces `payload` with its payload. Returns `None` once the
    /// other end is closed.
    ///
    /// # Errors
    ///
    /// Fails if the socket fails, if the other end violates the protocol, or if the VMs have ended
    /// without closing it.
    pub(crate) fn next(
        &mut self,
        mut socket: VmSocket<'_>,
        payload: &mut Vec<u8>,
    ) -> io::Result<Option<Frame>> {
        let header = loop {
            if let Ok((header, _)) = FrameHeader::read_from_prefix(self.received()) {
                break header;
            }
            if self.receive(socket)? == 0 {
                return match self.received() {
                    [] => Ok(None),
                    _ => Err(ErrorKind::UnexpectedEof.into()),
                };
            }
        };
        self.start = self.start.saturating_add(size_of::<FrameHeader>());
        let (kind, size, capacity) = header.check()?;
        payload.resize(size, 0);
        let received = self.received();
        let count = received.len().min(size);
        let (first, rest) = payload.split_at_mut(count);
        first.copy_from_slice(received.get(..count).unwrap_or_default());
        self.start = self.start.saturating_add(count);
        socket.read_exact(rest)?;
        let files = match kind {
            FrameKind::Save | FrameKind::Fork => mem::take(&mut self.files),
            FrameKind::Request | FrameKind::RequestWithFile | FrameKind::Restore => {
                if self.received().is_empty() {
                    self.files.clear();
                }
                Vec::new()
            }
        };
        Ok(Some(Frame {
            kind,
            capacity,
            files,
        }))
    }

    /// Returns the bytes that belong to no returned frame.
    fn received(&self) -> &[u8] {
        self.buffer.get(self.start..self.end).unwrap_or_default()
    }

    /// Waits for more bytes. Returns their number, which is zero once the other end is closed.
    fn receive(&mut self, socket: VmSocket<'_>) -> io::Result<usize> {
        // Less than a header is left.
        self.buffer.copy_within(self.start..self.end, 0);
        self.end = self.end.saturating_sub(self.start);
        self.start = 0;
        let room = self.buffer.get_mut(self.end..).unwrap_or_default();
        loop {
            let files = &mut self.files;
            match socket.receive(|socket| receive_with_available_files(socket, room, files)) {
                Ok(count) => {
                    // A compromised VM process can attach files to every frame.
                    self.files.truncate(MAX_FILES);
                    self.end = self.end.saturating_add(count);
                    return Ok(count);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;

    use kiln_unix_socket::send_with_files;
    use zerocopy::IntoBytes;

    use super::*;
    use crate::system;

    /// Returns the socket of a server that relies on the end of the connection.
    fn vm_socket(socket: &UnixStream) -> VmSocket<'_> {
        VmSocket::new(socket, None).unwrap()
    }

    #[test]
    fn requests_that_arrive_together_are_separate_frames() {
        let (mut client, server) = system::connection().unwrap();
        let large = vec![7; 3 * SIZE];
        let payloads: [&[u8]; 4] = [b"first", b"", &large, b"last"];
        for payload in payloads {
            let header = FrameHeader::request(payload.len().try_into().unwrap(), 80);
            client.write_all(header.as_bytes()).unwrap();
            client.write_all(payload).unwrap();
        }
        drop(client);
        let (mut reader, mut payload) = (FrameReader::new(), Vec::new());
        for expected in payloads {
            let frame = reader
                .next(vm_socket(&server), &mut payload)
                .unwrap()
                .unwrap();
            assert_eq!((frame.kind, frame.capacity), (FrameKind::Request, 80));
            assert_eq!(payload, expected);
        }
        assert!(
            reader
                .next(vm_socket(&server), &mut payload)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn files_belong_to_the_frame_that_they_were_sent_with() {
        let (mut client, server) = system::connection().unwrap();
        let file = File::open("/dev/null").unwrap();
        for _ in 0..2 {
            let request = FrameHeader::request(0, 80);
            client.write_all(request.as_bytes()).unwrap();
            let save = FrameHeader::save(5);
            send_with_files(&client, save.as_bytes(), &[file.as_fd()]).unwrap();
        }
        let (mut reader, mut payload) = (FrameReader::new(), Vec::new());
        for _ in 0..2 {
            let request = reader
                .next(vm_socket(&server), &mut payload)
                .unwrap()
                .unwrap();
            assert_eq!((request.kind, request.files.len()), (FrameKind::Request, 0));
            let save = reader
                .next(vm_socket(&server), &mut payload)
                .unwrap()
                .unwrap();
            assert_eq!((save.kind, save.files.len()), (FrameKind::Save, 1));
        }
    }

    #[test]
    fn files_of_a_request_are_closed() {
        let (client, server) = system::connection().unwrap();
        let file = File::open("/dev/null").unwrap();
        let request = FrameHeader::request(0, 80);
        send_with_files(&client, request.as_bytes(), &[file.as_fd()]).unwrap();
        let mut reader = FrameReader::new();
        reader
            .next(vm_socket(&server), &mut Vec::new())
            .unwrap()
            .unwrap();
        assert!(reader.files.is_empty());
    }

    #[test]
    fn an_incomplete_frame_is_an_error() {
        let (mut client, server) = system::connection().unwrap();
        client.write_all(&[1, 0, 0]).unwrap();
        drop(client);
        let error = FrameReader::new().next(vm_socket(&server), &mut Vec::new());
        assert_eq!(error.unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }
}
