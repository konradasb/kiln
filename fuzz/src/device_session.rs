//! A driver that performs arbitrary actions on the queues of a device.
//!
//! Random bytes are almost never a valid request, so the code behind the first checks would remain
//! untested. Each device type therefore provides almost valid requests. The remaining bytes
//! determine the actions on the queues.

use std::sync::Arc;
use std::time::{Duration, Instant};

use arbitrary::{Arbitrary, Unstructured};
use kiln_event_loop::{Step, Worker};
use kiln_virtio::{ActiveQueue, Descriptor, Device, DeviceUnderTest, SessionOrigin};
use vmm_sys_util::signal::block_signal;

/// The maximum time until a device completes the requests in flight.
const DEADLINE: Duration = Duration::from_secs(5);

/// The maximum number of worker iterations for one action of the driver. Each iteration does a
/// bounded amount of work, and a queue has a bounded size.
const MAX_TURNS: usize = 10_000;

/// The address of the queues. The driver can overwrite them.
const QUEUE_AREA: u64 = 0x1000;

/// `SIGPIPE`, which terminates the process when a device writes to a host program that has closed
/// its socket. The Rust runtime ignores the signal in Kiln, but not in a libFuzzer program.
const BROKEN_PIPE: i32 = 13;

/// The content of a chain.
#[derive(Debug)]
pub(crate) struct Request {
    /// The device-readable bytes.
    pub(crate) content: Vec<u8>,
    /// The number of device-writable bytes.
    pub(crate) room: u32,
}

/// The function that creates requests for a device type.
pub(crate) type MakeRequest = fn(&mut Unstructured<'_>) -> arbitrary::Result<Request>;

/// Creates a request of arbitrary bytes.
pub(crate) fn any_request(bytes: &mut Unstructured<'_>) -> arbitrary::Result<Request> {
    Ok(Request {
        content: Vec::arbitrary(bytes)?,
        room: u16::arbitrary(bytes)?.into(),
    })
}

/// The initial state of a session.
#[derive(Arbitrary, Debug)]
pub(crate) struct Beginning {
    /// The device features that the driver accepts, if the device offers them.
    accepted: u64,
    /// Whether the device is restored from a snapshot.
    is_resumed: bool,
}

/// An action of the driver, or of the host side of the device.
#[derive(Arbitrary, Debug)]
enum DriverStep {
    /// Makes a valid chain with a request available.
    AddRequest {
        /// The queue.
        queue: u8,
        /// The boundaries between the device-readable buffers.
        content_cuts: [u8; 2],
        /// The boundaries between the device-writable buffers.
        room_cuts: [u16; 2],
    },
    /// Writes a descriptor, and makes it available.
    AddDescriptor {
        /// The queue.
        queue: u8,
        /// The descriptor index.
        index: u8,
        /// The address of the buffer. Most aligned addresses are in RAM.
        address: u32,
        /// An addend to the address, which can make it overflow.
        is_at_the_end: bool,
        /// The length.
        length: u32,
        /// The flags.
        flags: u8,
        /// The index of the next descriptor.
        next: u8,
    },
    /// Overwrites the queues.
    Overwrite {
        /// The position.
        offset: u16,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// Advances the available index.
    SetAvailable {
        /// The queue.
        queue: u8,
        /// The number of chains.
        index: u16,
    },
    /// Notifies the device without a new chain.
    Notify {
        /// The queue.
        queue: u8,
    },
    /// Pauses and resumes the VM.
    Pause,
    /// Performs an action on the host side of the device.
    Host {
        /// The action.
        action: u8,
        /// The argument.
        content: Vec<u8>,
    },
}

/// The host side of a device, such as a network.
pub(crate) trait HostSide<D> {
    /// Performs an action, which can use the device itself.
    fn act(&mut self, device: &D, action: u8, content: &[u8]);

    /// Receives all output of the device.
    fn take(&mut self);
}

/// The host side of a device without one.
impl<D> HostSide<D> for () {
    fn act(&mut self, _device: &D, _action: u8, _content: &[u8]) {}

    fn take(&mut self) {}
}

/// Runs arbitrary driver actions on a device with a stepped worker. At the end, the device releases
/// its queues.
pub(crate) fn run<D: Device>(
    device: D,
    worker: &Arc<Worker>,
    host: &mut impl HostSide<D>,
    make_request: MakeRequest,
    input: &mut Unstructured<'_>,
) {
    // This fails if an earlier input has blocked the signal.
    let _ = block_signal(BROKEN_PIPE);
    let Ok(beginning) = Beginning::arbitrary(input) else {
        return;
    };
    let origin = if beginning.is_resumed {
        SessionOrigin::Resumed
    } else {
        SessionOrigin::NewDriver
    };
    let accepted = beginning.accepted & device.features();
    let mut session = Session {
        device: DeviceUnderTest::start_as(origin, device, accepted),
        worker,
        host,
        make_request,
        next_data: 0,
    };
    session.settle();
    while !input.is_empty() {
        let is_whole = DriverStep::arbitrary(input).and_then(|step| session.take_step(step, input));
        if is_whole != Ok(true) {
            break;
        }
        session.settle();
    }
    session.stop();
}

/// A device in use.
struct Session<'run, D, H> {
    /// The device.
    device: DeviceUnderTest<D>,
    /// The worker of the device.
    worker: &'run Arc<Worker>,
    /// The host side.
    host: &'run mut H,
    /// The function that creates requests.
    make_request: MakeRequest,
    /// The part of the RAM for the next chain.
    next_data: u64,
}

impl<D: Device, H: HostSide<D>> Session<'_, D, H> {
    /// Performs an action, and returns whether the device can continue.
    fn take_step(
        &mut self,
        step: DriverStep,
        input: &mut Unstructured<'_>,
    ) -> arbitrary::Result<bool> {
        match step {
            DriverStep::AddRequest {
                queue,
                content_cuts,
                room_cuts,
            } => {
                let request = (self.make_request)(input)?;
                self.add_request(self.queue(queue), &request, content_cuts, room_cuts);
            }
            DriverStep::AddDescriptor {
                queue,
                index,
                address,
                is_at_the_end,
                length,
                flags,
                next,
            } => {
                let base = if is_at_the_end { !0xffff } else { 0 };
                let descriptor = Descriptor {
                    // Twice the size of the RAM.
                    address: base | u64::from(address % 0x80_0000),
                    length,
                    flags: flags.into(),
                    next: next.into(),
                };
                let queue = self.queue(queue);
                let driver = self.device.drivers.get_mut(queue).unwrap();
                driver.write_descriptor(index.into(), &descriptor).unwrap();
                driver.make_available(index.into()).unwrap();
                self.device.notify(queue);
            }
            DriverStep::Overwrite { offset, bytes } => {
                self.device.write(QUEUE_AREA + u64::from(offset), &bytes);
            }
            DriverStep::SetAvailable { queue, index } => {
                let queue = self.queue(queue);
                let driver = self.device.drivers.get_mut(queue).unwrap();
                driver.set_available_index(index).unwrap();
                self.device.notify(queue);
            }
            DriverStep::Notify { queue } => self.device.notify(self.queue(queue)),
            DriverStep::Pause => {
                let queues = self.stop();
                let is_whole = queues.iter().all(|active| active.queue.state().is_some());
                if !is_whole {
                    return Ok(false);
                }
                self.device.resume(queues);
            }
            DriverStep::Host { action, content } => {
                self.host.act(&self.device.device, action, &content);
            }
        }
        Ok(true)
    }

    /// Returns an existing queue.
    fn queue(&self, number: u8) -> usize {
        usize::from(number) % self.device.drivers.len()
    }

    /// Makes a chain available. The chain uses an unused part of the RAM, unless too many chains
    /// are in flight.
    fn add_request(
        &mut self,
        queue: usize,
        request: &Request,
        content_cuts: [u8; 2],
        room_cuts: [u16; 2],
    ) {
        const SPACING: u64 = 0x4_0000;
        let start = DeviceUnderTest::<D>::DATA + self.next_data * SPACING;
        self.next_data = (self.next_data + 1) % 11;
        self.device.write(start, &request.content);
        let size = u64::try_from(request.content.len()).unwrap();
        let readable = buffers(start, size, content_cuts.map(u64::from));
        let writable = buffers(start + size, request.room.into(), room_cuts.map(u64::from));
        if !readable.is_empty() || !writable.is_empty() {
            self.device.ask(queue, &readable, &writable);
        }
    }

    /// Runs the worker until it is idle.
    fn settle(&mut self) {
        let is_settled = (0..MAX_TURNS).any(|_| {
            self.host.take();
            self.worker.step(Duration::ZERO) == Step::Idle
        });
        assert!(is_settled, "the device does not become idle");
    }

    /// Stops the device, and returns its queues.
    fn stop(&mut self) -> Vec<ActiveQueue> {
        let mut queues = self.device.device.stop();
        let deadline = Instant::now() + DEADLINE;
        loop {
            let step = self.worker.step(Duration::ZERO);
            // A stopped device causes no further events, so a wait would last until its timeout.
            if let Some(queues) = queues.wait(Duration::ZERO) {
                return queues;
            }
            assert!(Instant::now() < deadline, "the device does not stop");
            if step == Step::Idle {
                // This waits only for requests in flight.
                self.worker.step(Duration::from_millis(10));
            }
        }
    }
}

/// Returns the addresses and lengths of the buffers for this many bytes. No buffer is empty.
pub(crate) fn buffers(start: u64, size: u64, cuts: [u64; 2]) -> Vec<(u64, u64)> {
    let mut buffers = Vec::new();
    let mut position = start;
    let mut rest = size;
    for cut in cuts.into_iter().chain([u64::MAX]) {
        let size = cut.min(rest);
        if size > 0 {
            buffers.push((position, size));
        }
        position += size;
        rest -= size;
    }
    buffers
}
