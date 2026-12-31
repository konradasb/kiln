//! Tests with a simulated VM over a real socket, and with Kiln's own client.

mod conversations;
mod failures;
mod sockets;

use std::os::unix::fs::{FileExt, PermissionsExt};
use std::sync::Mutex;
use std::sync::mpsc::Receiver;

use super::*;
use crate::gate::Gate;
use crate::lock;
use crate::simulated_vm::SimulatedVm;

/// The first message of a VM with two pages of memory.
const HELLO: &str = r#"{"hello":{"versions":[1],"snapshot":"5f","memory_bytes":8192,"page_bytes":4096,"piece_bytes":2097152,"window":64}}"#;

/// The answer in the first version of the protocol.
const FIRST_WELCOME: ServerMessage = ServerMessage::Welcome {
    version: 1,
    memory: None,
};

/// A memory in which every byte of a chunk is the number of the chunk.
#[derive(Default)]
struct Numbered {
    /// The chunks that are known to contain zeros.
    zeros: Vec<u64>,
    /// Holds the fetches.
    gate: Option<Gate>,
    /// The chunks that the guest has waited for.
    waited: Mutex<Vec<u64>>,
}

impl MemorySource for Numbered {
    fn fetch(&self, chunk: u64, cancellation: &Cancellation) -> Result<Chunk, SourceError> {
        if let Some(gate) = &self.gate {
            gate.pass(chunk, cancellation)?;
        }
        // The second page is ignored if a chunk has one page.
        Ok(Chunk::bytes(page(chunk).repeat(2)))
    }

    fn is_zero(&self, chunk: u64) -> bool {
        self.zeros.contains(&chunk)
    }

    fn waited(&self, chunk: u64) {
        lock(&self.waited).push(chunk);
    }
}

/// A memory whose chunks this function returns.
struct Fetching<Function>(Function);

impl<Function> MemorySource for Fetching<Function>
where
    Function: Fn(u64, &Cancellation) -> Result<Chunk, SourceError> + Send + Sync,
{
    fn fetch(&self, chunk: u64, cancellation: &Cancellation) -> Result<Chunk, SourceError> {
        (self.0)(chunk, cancellation)
    }
}

/// Returns the content of a numbered page.
fn page(number: u64) -> Vec<u8> {
    vec![u8::try_from(number % 256).unwrap(); 4096]
}

/// Returns a memory with chunks of one page.
fn memory(chunks: u64, source: impl MemorySource + 'static) -> Memory {
    Memory::new(chunks * PAGE_SIZE, PAGE_SIZE, Arc::new(source)).unwrap()
}

/// Returns a numbered memory whose fetches wait, and the numbers of the started fetches.
fn gated() -> (Arc<Numbered>, Receiver<u64>) {
    let (gate, starts) = Gate::new();
    let source = Numbered {
        gate: Some(gate),
        ..Numbered::default()
    };
    (Arc::new(source), starts)
}

/// Connects a VM to a server for this memory with two concurrent fetches.
fn connect(memory: Memory) -> SimulatedVm<ServerMessage> {
    connect_until(memory, &Cancellation::new().unwrap())
}

/// Does the same with a cancellation.
fn connect_until(memory: Memory, stop: &Cancellation) -> SimulatedVm<ServerMessage> {
    let stop = stop.clone();
    SimulatedVm::connect(move |socket| {
        let server = Server::new(|_: &Vm, _: &Cancellation| Ok(memory.clone()));
        let server = server.with_parallel(NonZeroUsize::new(2).unwrap());
        server.serve_connection(socket, &stop)
    })
}

/// Performs the handshake of a VM with this number of pages.
fn greet(vm: &SimulatedVm<ServerMessage>, pages: u64, window: usize) {
    let size = pages * PAGE_SIZE;
    vm.say(format!(
        r#"{{"hello":{{"versions":[1,2],"snapshot":"5f","memory_bytes":{size},"page_bytes":4096,"piece_bytes":2097152,"window":{window}}}}}"#
    ));
    // These memories have no identity.
    assert_eq!(vm.hear(), FIRST_WELCOME);
}

/// Acknowledges an offer.
fn take(vm: &SimulatedVm<ServerMessage>, id: u64) {
    vm.say(format!(r#"{{"taken":{{"id":{id}}}}}"#));
}

/// Waits for an offer. Returns its ID, its range and its content.
fn hear_offer(vm: &SimulatedVm<ServerMessage>) -> (u64, Part, Vec<u8>) {
    let (message, file) = vm.hear_with_file();
    let ServerMessage::Provide {
        id,
        position,
        size,
        offset,
    } = message
    else {
        unreachable!("{message:?}");
    };
    let mut content = vec![0; usize::try_from(size).unwrap()];
    file.unwrap().read_exact_at(&mut content, offset).unwrap();
    (id, Part { position, size }, content)
}

/// Returns a range of pages.
fn pages(numbers: Range<u64>) -> Part {
    Part::from(numbers.start * PAGE_SIZE..numbers.end * PAGE_SIZE)
}
