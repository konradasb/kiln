//! The device for a shared host directory, with an arbitrary driver and an arbitrary file server.

use std::fs::File;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use arbitrary::{Arbitrary, Unstructured};
use kiln_event_loop::Worker;
use kiln_file_server::Connection;
use kiln_shared_directory::SharedDirectory;
use kiln_unix_socket::{GuestDescriptors, send_with_files};
use rustix::fs::{MemfdFlags, memfd_create};

use crate::device_session::{self, HostSide, Request, any_request};

/// The size of a frame header: the type, the size and the size of the reply buffer.
const HEADER_SIZE: usize = 12;

/// The type of a frame for a request that transfers content of an open file.
const REQUEST_WITH_FILE: usize = 4;

/// The size of the shared file. The driver can write to it, but only within a few requests.
const FILE_SIZE: usize = 10_000;

/// A request that uses an open file. The device executes it itself once it has the file.
#[derive(Arbitrary, Clone, Copy, Debug)]
struct FileRequest {
    /// The operation.
    operation: Operation,
    /// The number of the open file, from a small range so that requests use the same file.
    handle: u8,
    /// The position in the file.
    offset: Offset,
    /// The number of bytes.
    size: u32,
    /// The number of bytes that a write contains.
    content_size: u16,
    /// The size of the reply buffer.
    room: u16,
}

/// The operation of a request.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Operation {
    /// A read.
    Read,
    /// A write, possibly at the end of the file.
    Write(bool),
    /// The end of the use of an open file.
    Release,
    /// The start of a new session, which closes all files.
    Initialize,
}

/// A position in a file.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Offset {
    /// A position in the file, or shortly after its end.
    Low(u16),
    /// Any position.
    Any(u64),
}

impl FileRequest {
    /// Returns the request of the driver.
    fn request(self) -> Request {
        /// The flag `O_APPEND` of Linux.
        const APPEND: u32 = 0x400;
        let (operation, flags) = match self.operation {
            Operation::Read => (15, 0),
            Operation::Write(appends) => (16, if appends { APPEND } else { 0 }),
            Operation::Release => (18, 0),
            Operation::Initialize => (26, 0_u32),
        };
        let offset = match self.offset {
            Offset::Low(offset) => offset.into(),
            Offset::Any(offset) => offset,
        };
        let content_size = usize::from(self.content_size % 9000);
        let content_size = if operation == 16 { content_size } else { 0 };
        let size = match self.operation {
            Operation::Write(_) => u32::from(self.content_size % 9000),
            _ => self.size,
        };
        // The size of the request, the operation, its number, the node, and the process.
        let mut content = [80_u32, operation, 1, 0, 1, 0, 0, 0, 0, 0]
            .map(u32::to_ne_bytes)
            .concat();
        content.extend(u64::from(self.handle % 3).to_ne_bytes());
        content.extend(offset.to_ne_bytes());
        // The size, flags of the transfer, the owner of a lock, flags of the file, and padding.
        content.extend([size, 0, 0, 0, flags, 0].map(u32::to_ne_bytes).concat());
        content.resize(content.len() + content_size, 7);
        Request {
            content,
            room: self.room.into(),
        }
    }
}

/// Creates a request, mostly for an open file.
fn file_request(bytes: &mut Unstructured<'_>) -> arbitrary::Result<Request> {
    if bytes.ratio(1, 4)? {
        return any_request(bytes);
    }
    Ok(FileRequest::arbitrary(bytes)?.request())
}

/// A file server that replies with arbitrary bytes, and passes a file.
struct Server {
    /// The open file.
    file: File,
    /// The server's end of the socket.
    socket: UnixStream,
    /// The received part of the next frame.
    pending: Vec<u8>,
    /// The payload of each reply.
    payload: Vec<u8>,
    /// The number of the grant for the file.
    grant: u32,
}

impl HostSide<SharedDirectory> for Server {
    fn act(&mut self, _device: &SharedDirectory, action: u8, content: &[u8]) {
        match action & 3 {
            0 | 1 => {
                self.payload = content.to_vec();
                self.grant = u32::from(action >> 2);
            }
            2 => {
                // The server violates the protocol, and exits.
                let _ = self.socket.write(content);
                let _ = self.socket.shutdown(Shutdown::Both);
            }
            _ => {
                let _ = self.socket.shutdown(Shutdown::Both);
            }
        }
    }

    fn take(&mut self) {
        let mut bytes = [0; 4096];
        while let Ok(count) = self.socket.read(&mut bytes)
            && count > 0
        {
            self.pending.extend(&bytes[..count]);
            self.reply();
        }
    }
}

impl Server {
    /// Replies to each complete frame.
    fn reply(&mut self) {
        while let Some((header, rest)) = self.pending.split_first_chunk::<HEADER_SIZE>() {
            let field = |index: usize| {
                let bytes = header[index * 4..][..4].try_into().unwrap();
                usize::try_from(u32::from_ne_bytes(bytes)).unwrap()
            };
            let (kind, size, room) = (field(0), field(1), field(2));
            if rest.len() < size {
                return;
            }
            self.pending.drain(..HEADER_SIZE + size);
            let payload = &self.payload[..self.payload.len().min(room)];
            let size = u32::try_from(payload.len()).unwrap();
            let header = [size, self.grant].map(u32::to_ne_bytes).concat();
            let files = [self.file.as_fd()];
            let files = if kind == REQUEST_WITH_FILE {
                &files[..]
            } else {
                &[]
            };
            // The device may have disconnected this server already.
            let _ = send_with_files(&self.socket, &[&*header, payload].concat(), files);
        }
    }
}

/// Sends arbitrary requests of a driver to a server that sends arbitrary replies.
pub fn shared_directory(data: &[u8]) {
    let (near, socket) = UnixStream::pair().unwrap();
    socket.set_nonblocking(true).unwrap();
    let worker = Arc::new(Worker::stepped().unwrap());
    let connection = Connection::new(near).unwrap();
    let descriptors = GuestDescriptors::of_limit(None);
    let device = SharedDirectory::new(Arc::clone(&worker), "fuzz", connection, descriptors);
    let file = memfd_create("shared", MemfdFlags::CLOEXEC).unwrap();
    let mut file = File::from(file);
    file.write_all(&[7; FILE_SIZE]).unwrap();
    let mut server = Server {
        file,
        socket,
        pending: Vec::new(),
        payload: vec![0; 16],
        grant: 2,
    };
    let input = &mut Unstructured::new(data);
    device_session::run(device, &worker, &mut server, file_request, input);
}

#[cfg(test)]
mod tests {
    use kiln_file_server::FileUse;

    use super::*;

    /// Detects requests that the device never executes itself.
    #[test]
    fn the_device_recognises_the_requests_for_open_files() {
        let effect = |operation| {
            let request = FileRequest {
                operation,
                handle: 2,
                offset: Offset::Low(3),
                size: 4,
                content_size: 5,
                room: 100,
            };
            FileUse::of(
                request.request().content[..FileUse::EXAMINED_SIZE]
                    .try_into()
                    .unwrap(),
            )
        };
        for (operation, size) in [(Operation::Read, 4), (Operation::Write(false), 5)] {
            let FileUse::Transfer(transfer) = effect(operation) else {
                unreachable!("{operation:?} transfers content");
            };
            let found = (transfer.handle, transfer.offset, transfer.size);
            assert_eq!(found, (2, 3, size));
        }
        assert_eq!(effect(Operation::Write(true)), FileUse::None);
        assert_eq!(effect(Operation::Release), FileUse::Release(2));
        assert_eq!(effect(Operation::Initialize), FileUse::ReleaseAll);
    }
}
