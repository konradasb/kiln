//! Tests with a simulated VM over a real socket, and with Kiln's own client.

mod conversations;
mod failures;
mod isolation;
mod sockets;

use std::collections::BTreeSet;
use std::fs::File;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use kiln_disk_protocol::Part;
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;
use crate::gate::Gate;
use crate::lock;
use crate::simulated_vm::SimulatedVm;

/// The size of a piece.
const PIECE: u64 = 4096;

/// The first message of a VM.
const HELLO: &str = r#"{"hello":{"versions":[1,2],"image":"debian"}}"#;

/// An image in which every byte of a piece is the number of the piece plus one.
#[derive(Default)]
struct Numbered {
    /// The pieces that the cache file already contains.
    ready: Vec<u64>,
    /// Holds the fetches.
    gate: Option<Gate>,
    /// The number of completed fetches.
    fetched: AtomicU32,
    /// The pieces that a guest has waited for.
    waited: Mutex<Vec<u64>>,
}

impl DiskSource for Numbered {
    fn fetch(&self, piece: u64, cancellation: &Cancellation) -> Result<Vec<u8>, SourceError> {
        if let Some(gate) = &self.gate {
            gate.pass(piece, cancellation)?;
        }
        self.fetched.fetch_add(1, Ordering::Relaxed);
        Ok(content(piece))
    }

    fn is_ready(&self, piece: u64) -> bool {
        self.ready.contains(&piece)
    }

    fn waited(&self, piece: u64) {
        lock(&self.waited).push(piece);
    }
}

/// An image whose pieces this function returns.
struct Fetching<Function>(Function);

impl<Function> DiskSource for Fetching<Function>
where
    Function: Fn(u64, &Cancellation) -> Result<Vec<u8>, SourceError> + Send + Sync,
{
    fn fetch(&self, piece: u64, cancellation: &Cancellation) -> Result<Vec<u8>, SourceError> {
        (self.0)(piece, cancellation)
    }
}

/// Returns the content of a numbered piece.
fn content(piece: u64) -> Vec<u8> {
    vec![u8::try_from(piece + 1).unwrap(); 4096]
}

/// Returns an empty cache file.
fn cache() -> File {
    File::from(memfd_create("cache", MemfdFlags::CLOEXEC).unwrap())
}

/// Returns settings for this number of pieces, with two concurrent fetches.
fn settings(count: u64) -> ImageSettings {
    ImageSettings {
        parallel: NonZeroUsize::new(2).unwrap(),
        ..ImageSettings::new(count * PIECE, PIECE)
    }
}

/// Returns an image with this number of pieces.
fn image(count: u64, source: impl DiskSource + 'static) -> Image {
    Image::new(cache(), settings(count), Arc::new(source)).unwrap()
}

/// Returns a numbered image whose fetches wait, and the numbers of the started fetches.
fn gated() -> (Arc<Numbered>, Receiver<u64>) {
    let (gate, starts) = Gate::new();
    let source = Numbered {
        gate: Some(gate),
        ..Numbered::default()
    };
    (Arc::new(source), starts)
}

/// Connects a VM to a server for this image.
fn connect(image: &Image) -> SimulatedVm<ServerMessage> {
    connect_until(image, &Cancellation::new().unwrap())
}

/// Does the same with a cancellation.
fn connect_until(image: &Image, stop: &Cancellation) -> SimulatedVm<ServerMessage> {
    let (image, stop) = (image.clone(), stop.clone());
    SimulatedVm::connect(move |socket| {
        let server = Server::new(|_: &str, _: &Cancellation| Ok(image.clone()));
        server.serve_connection(socket, &stop)
    })
}

/// Connects a VM, and performs the handshake. Returns the cache file too.
fn attach(image: &Image) -> (SimulatedVm<ServerMessage>, File) {
    let vm = connect(image);
    vm.say(HELLO);
    let (message, file) = vm.hear_with_file();
    let welcome = ServerMessage::Welcome {
        version: 1,
        disk_bytes: image.pieces().disk_size(),
        piece_bytes: PIECE,
    };
    assert_eq!(message, welcome);
    (vm, file.unwrap())
}

/// Requests these pieces.
fn want(vm: &SimulatedVm<ServerMessage>, pieces: Range<u64>) {
    let Part { position, size } = part(pieces);
    vm.want(position, size);
}

/// Waits until this number of pieces is ready, and returns their numbers.
fn hear_ready(vm: &SimulatedVm<ServerMessage>, count: usize) -> Vec<u64> {
    let mut ready = BTreeSet::new();
    while ready.len() < count {
        let message = vm.hear();
        let ServerMessage::Ready(Part { position, size }) = message else {
            unreachable!("{message:?}");
        };
        for piece in position / PIECE..(position + size) / PIECE {
            assert!(ready.insert(piece), "piece {piece} was reported twice");
        }
    }
    ready.into_iter().collect()
}

/// Returns the range of these pieces.
fn part(pieces: Range<u64>) -> Part {
    Part {
        position: pieces.start * PIECE,
        size: (pieces.end - pieces.start) * PIECE,
    }
}
