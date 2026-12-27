//! A virtqueue for tests, with a driver in place of a guest.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Instant;

use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_packet_filter::{PacketFilter, Surroundings};
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::{ActiveQueue, AdaptivePolling, Buffer, Driver, Queue};
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

/// The start of the memory that a test can use. The size of this memory is 1 MiB.
pub(crate) const DATA: u64 = 0x10_0000;

/// The driver side of a queue.
pub(crate) struct TestQueue {
    memory: GuestMemory,
    driver: Driver,
}

impl TestQueue {
    /// Returns the driver side and the device side of a queue.
    pub(crate) fn new(size: u16) -> (Self, ActiveQueue) {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_mib(2),
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        let driver = Driver::new(&memory, GuestAddress::new(0), size);
        let queue = Queue::new(memory.clone(), &driver.queue_state(true)).unwrap();
        let active = ActiveQueue {
            index: 0,
            queue,
            notifications: Arc::new(EventFd::new(EFD_NONBLOCK).unwrap()),
            interrupt: None,
        };
        (Self { memory, driver }, active)
    }

    /// Adds a descriptor chain. Each buffer is an address and a size.
    pub(crate) fn add(&mut self, readable: &[(u64, u64)], writable: &[(u64, u64)]) {
        let buffers = |list: &[(u64, u64)]| -> Vec<Buffer> {
            let buffers = list.iter().map(|(address, size)| Buffer {
                address: GuestAddress::new(*address),
                size: ByteSize::from_bytes(*size),
            });
            buffers.collect()
        };
        let (readable, writable) = (buffers(readable), buffers(writable));
        self.driver.add(&readable, &writable).unwrap();
    }

    /// Returns the used chains: the index of the first descriptor, and the number of written bytes.
    pub(crate) fn used(&mut self) -> Vec<(u32, u32)> {
        self.driver.take_used().unwrap()
    }

    pub(crate) fn read(&self, address: u64, size: usize) -> Vec<u8> {
        let mut bytes = vec![0; size];
        let address = GuestAddress::new(address);
        self.memory.read_bytes(address, &mut bytes).unwrap();
        bytes
    }

    pub(crate) fn write(&self, address: u64, bytes: &[u8]) {
        let address = GuestAddress::new(address);
        self.memory.write_bytes(address, bytes).unwrap();
    }
}

/// Returns the state of a device that waits for notifications.
pub(crate) fn idle_polling() -> AdaptivePolling {
    AdaptivePolling::new(Instant::now())
}

/// An ARP request for the address of the metadata service, with a virtio header.
pub(crate) const QUESTION: [u8; 54] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // The virtio header.
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 2, 0, 0, 0, 0, 9, 8, 6, // The Ethernet header.
    0, 1, 8, 0, 6, 4, 0, 1, // An ARP request.
    2, 0, 0, 0, 0, 9, 10, 0, 0, 2, // The sender.
    0, 0, 0, 0, 0, 0, 169, 254, 169, 254, // The target.
];

/// The question for the address of `a.example` in a DNS message, after the header.
const NAME: [u8; 15] = *b"\x01a\x07example\0\0\x01\0\x01";

/// Returns a filter that permits only `a.example`.
pub(crate) fn name_filter() -> PacketFilter {
    let surroundings = Surroundings {
        host: Ipv4Addr::new(198, 18, 0, 6),
        name_server: Ipv4Addr::new(198, 18, 0, 1),
    };
    PacketFilter::new(surroundings, vec!["a.example".parse().unwrap()])
}

/// Returns a frame with a UDP datagram, with a virtio header.
fn datagram(addresses: [u8; 8], ports: [u8; 4], content: &[&[u8]]) -> Vec<u8> {
    let content = content.concat();
    let size = u8::try_from(content.len() + 8).unwrap();
    let mut frame = vec![0; 12];
    frame.extend([2, 0, 0, 0, 0, 9, 2, 0, 0, 0, 0, 8, 8, 0]);
    frame.extend([0x45, 0, 0, size + 20, 0, 0, 0x40, 0, 64, 17, 0, 0]);
    frame.extend(addresses);
    frame.extend(ports);
    frame.extend([0, size, 0, 0]);
    frame.extend(content);
    frame
}

/// Returns a DHCP request that looks for servers, with a virtio header.
pub(crate) fn dhcp_request() -> Vec<u8> {
    let mut message = vec![1, 1, 6, 0, 1, 2, 3, 4];
    message.resize(236, 0);
    message.extend([99, 130, 83, 99, 53, 1, 1, 255]);
    let mut frame = vec![0; 12];
    frame.extend([0xff; 6]);
    frame.extend([2, 0, 0, 0, 0, 9, 8, 0]);
    frame.extend([0x45, 0, 1, 16, 0, 0, 0, 0, 64, 17, 0, 0]);
    frame.extend([0, 0, 0, 0, 255, 255, 255, 255]);
    frame.extend([0, 68, 0, 67, 0, 252, 0, 0]);
    frame.extend(message);
    frame
}

/// Returns a question of the guest for the address of `a.example`.
pub(crate) fn dns_question() -> Vec<u8> {
    let header = [0, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    datagram(
        [198, 18, 0, 2, 198, 18, 0, 1],
        [0x9c, 0x40, 0, 53],
        &[&header, &NAME],
    )
}

/// Returns the response to [`dns_question`], with the address 1.2.3.4.
pub(crate) fn dns_response() -> Vec<u8> {
    let header = [0, 7, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
    let record = [0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 1, 2, 3, 4];
    datagram(
        [198, 18, 0, 1, 198, 18, 0, 2],
        [0, 53, 0x9c, 0x40],
        &[&header, &NAME, &record],
    )
}
