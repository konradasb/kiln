//! The messages of a VM process to a memory server or a disk server of the library. The guest may
//! have taken over the process, and sends arbitrary messages.

mod disk;
mod memory;

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::thread;

use arbitrary::Arbitrary;
use kiln_content_server::ServerError;
use kiln_message_socket::MAX_MESSAGE_SIZE;
use kiln_unix_socket::{is_temporary, receive_with_files, send_with_files};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::{Errno, ioctl_fionbio};
use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The page size, which is also the size of a piece of a disk.
const PAGE_SIZE: u64 = 4096;

/// The input.
#[derive(Arbitrary, Debug)]
enum Input {
    /// VMs of a disk server.
    Disk(disk::Input),
    /// A VM of a memory server.
    Memory(memory::Input),
}

/// Runs arbitrary messages of VMs. Only valid ones have an effect, and every invalid one ends its
/// own connection with an error.
pub fn content_server(data: &[u8]) {
    match crate::input(data) {
        Some(Input::Disk(input)) => disk::run(&input),
        Some(Input::Memory(input)) => memory::run(&input),
        None => {}
    }
}

/// The effect of a message on the connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Effect {
    /// The connection continues.
    Continues,
    /// The connection ends without an error.
    Ends,
    /// The server reports an error, and closes the connection.
    Fails,
}

/// The process of a VM, which receives messages of the type `Message`.
struct Vm<Message> {
    /// The connection.
    socket: OwnedFd,
    /// The messages that the VM has received, but not examined.
    inbox: VecDeque<(Message, Option<File>)>,
    /// Whether the server has closed the connection.
    has_ended: bool,
}

impl<Message: DeserializeOwned> Vm<Message> {
    /// Creates a VM, and returns the other end of its connection.
    fn new() -> (Self, OwnedFd) {
        let (family, kind) = (AddressFamily::UNIX, SocketType::SEQPACKET);
        let (socket, server) = socketpair(family, kind, SocketFlags::CLOEXEC, None).unwrap();
        ioctl_fionbio(&socket, true).unwrap();
        let vm = Self {
            socket,
            inbox: VecDeque::new(),
            has_ended: false,
        };
        (vm, server)
    }

    /// Sends a packet, optionally with a file. A server with a full socket receives nothing until
    /// the VM has received its messages.
    fn send(&mut self, packet: &[u8], has_file: bool) {
        let file = has_file.then(|| self.socket.try_clone().unwrap());
        let files: Vec<_> = file.iter().map(AsFd::as_fd).collect();
        while let Err(error) = send_with_files(&self.socket, packet, &files) {
            if !is_temporary(&error) {
                assert!(is_end(&error), "{error}");
                return;
            }
            self.wait(PollFlags::IN | PollFlags::OUT);
            self.receive();
        }
    }

    /// Moves all messages from the socket to the inbox.
    fn receive(&mut self) {
        let mut packet = vec![0; MAX_MESSAGE_SIZE];
        while !self.has_ended {
            let mut files = Vec::new();
            match receive_with_files(&self.socket, &mut packet, &mut files) {
                Ok(0) => self.has_ended = true,
                Ok(size) => {
                    let message = serde_json::from_slice(&packet[..size]).unwrap();
                    assert!(files.len() <= 1);
                    self.inbox.push_back((message, files.pop().map(File::from)));
                }
                Err(error) if is_temporary(&error) => return,
                // Linux reports once that the server has not read all messages.
                Err(error) => assert!(is_end(&error), "{error}"),
            }
        }
    }

    /// Waits for a message. Returns `None` if the server has closed the connection.
    fn next(&mut self) -> Option<(Message, Option<File>)> {
        while self.inbox.is_empty() && !self.has_ended {
            self.wait(PollFlags::IN);
            self.receive();
        }
        self.inbox.pop_front()
    }

    /// Waits for an event of the socket.
    fn wait(&self, events: PollFlags) {
        while let Err(error) = poll(&mut [PollFd::new(&self.socket, events)], None) {
            // The timer signal of libFuzzer interrupts system calls.
            assert_eq!(error, Errno::INTR);
        }
    }
}

/// Connects a VM to a server in another thread, and runs the process of the VM. `process` returns
/// the effect of the last message, to which the result of the server must correspond. It returns
/// `None` if the result can be any.
fn connect<Message: DeserializeOwned>(
    serve: impl FnOnce(OwnedFd) -> Result<(), ServerError> + Send,
    process: impl FnOnce(&mut Vm<Message>) -> Option<Effect>,
) {
    let (mut vm, server) = Vm::new();
    thread::scope(|scope| {
        let server = scope.spawn(|| serve(server));
        let effect = process(&mut vm);
        drop(vm);
        let result = server.join().unwrap();
        if let Some(effect) = effect {
            assert_eq!(result.is_err(), effect == Effect::Fails, "{result:?}");
        }
    });
}

/// Returns the message in a packet, or its effect if there is none.
fn message_in<Message: DeserializeOwned>(packet: &[u8]) -> Result<Message, Effect> {
    if packet.is_empty() {
        // An empty packet is indistinguishable from the end of the connection.
        return Err(Effect::Ends);
    }
    serde_json::from_slice(packet).map_err(|_| Effect::Fails)
}

/// Returns the packet with a message.
fn packet_of(message: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(message).unwrap()
}

/// Returns whether an error means that the server has closed the connection.
fn is_end(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
    )
}

/// Returns a file with this content.
fn file_with(content: &[u8]) -> File {
    let file = File::from(memfd_create("kiln-fuzz", MemfdFlags::CLOEXEC).unwrap());
    file.write_all_at(content, 0).unwrap();
    file
}

/// Returns the content of these pages. Each page consists of its number plus one.
fn content(pages: impl IntoIterator<Item = u64>) -> Vec<u8> {
    let page = |number: u64| [u8::try_from(number + 1).unwrap(); 4096];
    pages.into_iter().flat_map(page).collect()
}

/// Returns whether a bit is set.
fn has_bit(bits: u16, number: u64) -> bool {
    u32::try_from(number).is_ok_and(|number| bits.checked_shr(number).unwrap_or(0) & 1 == 1)
}
