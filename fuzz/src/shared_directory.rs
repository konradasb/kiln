//! The device for a shared host directory, with an arbitrary driver and an arbitrary file server.

use std::fs::File;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use arbitrary::Unstructured;
use kiln_event_loop::Worker;
use kiln_file_server::Connection;
use kiln_shared_directory::SharedDirectory;
use kiln_unix_socket::{GuestDescriptors, send_with_files};
use rustix::fs::{MemfdFlags, memfd_create};
use vmm_sys_util::signal::block_signal;

use crate::device_session::{self, HostSide, any_request};

/// The size of a frame header: the type, the size and the size of the reply buffer.
const HEADER_SIZE: usize = 12;

/// `SIGPIPE`, which terminates the process when the device writes to a server that has exited. The
/// Rust runtime ignores the signal in Kiln, but not in a libFuzzer program.
const BROKEN_PIPE: i32 = 13;

/// The type of a frame for a request that transfers content of an open file.
const REQUEST_WITH_FILE: usize = 4;

/// The size of the shared file. The driver can write to it, but only within a few requests.
const FILE_SIZE: usize = 10_000;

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
    // This fails if an earlier input has blocked the signal.
    let _ = block_signal(BROKEN_PIPE);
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
    device_session::run(device, &worker, &mut server, any_request, input);
}
