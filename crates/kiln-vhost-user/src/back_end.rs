//! A connected back end, as a sequence of exchanges.

use std::os::fd::{AsFd, OwnedFd};

use kiln_memory::GuestMemory;
use kiln_virtio::QueueLayout;
use vmm_sys_util::eventfd::EventFd;
use zerocopy::{FromBytes, IntoBytes};

use crate::BackEndError;
use crate::connection::Connection;
use crate::event_descriptor::descriptor_of;
use crate::memory_table::{MemoryTable, front_end_address};
use crate::message::{
    ConfigurationPart, HAS_PROTOCOL_FEATURES, QueueAddresses, QueueNumber, RecordLayout, Request,
    protocol,
};

/// A back end that has agreed on the features of the protocol.
#[derive(Debug)]
pub(crate) struct BackEnd {
    /// The connection.
    pub(crate) connection: Connection,
    /// The features of the device.
    pub(crate) features: u64,
    /// The selected features of the protocol.
    protocol_features: u64,
    /// The maximum number of queues, if the back end reports it.
    pub(crate) max_queue_count: Option<u64>,
    /// The version of the guest memory that the back end has received.
    memory_version: Option<u64>,
    /// Whether the back end may have taken requests since the last stop.
    pub(crate) may_have_requests: bool,
}

/// A record of the requests in flight, which a new back end needs to continue the work of an old
/// one. Only the back ends know its content.
#[derive(Debug)]
pub(crate) struct RequestRecord {
    /// The place of the record in its file.
    layout: RecordLayout,
    /// The file.
    file: OwnedFd,
}

/// A queue for a back end.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ServedQueue<'a> {
    /// The index of the queue.
    pub(crate) index: u32,
    /// The size and the addresses.
    pub(crate) layout: QueueLayout,
    /// The position of the next chain to take.
    pub(crate) position: u16,
    /// Signalled when the guest has added chains.
    pub(crate) notifications: &'a EventFd,
    /// Interrupts the guest.
    pub(crate) interrupt: &'a EventFd,
    /// Whether the driver uses the queue.
    pub(crate) is_enabled: bool,
}

impl BackEnd {
    /// Agrees on the features of the protocol over a new connection.
    pub(crate) fn negotiate(mut connection: Connection) -> Result<Self, BackEndError> {
        connection.tell(Request::Begin, &[], &[])?;
        let features = number(&connection.ask(Request::Features, &[])?)?;
        if features & HAS_PROTOCOL_FEATURES == 0 {
            let what = "negotiation of protocol features (`VHOST_USER_F_PROTOCOL_FEATURES`)";
            return Err(BackEndError::Unsupported { what });
        }
        let offered = number(&connection.ask(Request::ProtocolFeatures, &[])?)?;
        let protocol_features = offered & protocol::ALL;
        let payload = protocol_features.as_bytes();
        connection.tell(Request::AcceptProtocolFeatures, payload, &[])?;
        if protocol_features & protocol::RESULTS != 0 {
            connection.expect_results();
        }
        let max_queue_count = if protocol_features & protocol::QUEUE_COUNT != 0 {
            Some(number(&connection.ask(Request::QueueCount, &[])?)?)
        } else {
            None
        };
        let of_changes = protocol::BACK_END_REQUESTS | protocol::CONFIGURATION;
        if protocol_features & of_changes == of_changes {
            connection.accept_requests()?;
        }
        Ok(Self {
            connection,
            features,
            protocol_features,
            max_queue_count,
            memory_version: None,
            may_have_requests: false,
        })
    }

    /// Returns the first `size` bytes of the configuration space.
    pub(crate) fn registers(&mut self, size: usize) -> Result<Vec<u8>, BackEndError> {
        if self.protocol_features & protocol::CONFIGURATION == 0 {
            let what = "a configuration space (`VHOST_USER_PROTOCOL_F_CONFIG`)";
            return Err(BackEndError::Unsupported { what });
        }
        let part = ConfigurationPart {
            offset: 0,
            size: u32::try_from(size).unwrap_or(u32::MAX),
            flags: 0,
        };
        let request = [part.as_bytes(), &vec![0; size]].concat();
        let reply = self.connection.ask(Request::Configuration, &request)?;
        let registers = reply.get(size_of::<ConfigurationPart>()..);
        let registers = registers.filter(|registers| registers.len() == size);
        registers.map(<[u8]>::to_vec).ok_or(BackEndError::Rejected {
            request: "GET_CONFIG",
        })
    }

    /// Creates a record of the requests in flight. The back end must support it.
    pub(crate) fn new_record(
        &mut self,
        queue_count: u16,
        queue_size: u16,
    ) -> Result<RequestRecord, BackEndError> {
        let wanted = RecordLayout {
            size: 0,
            position: 0,
            queue_count,
            queue_size,
            padding: 0,
        };
        let request = Request::NewRecord;
        let (reply, file) = self.connection.ask_for_file(request, wanted.as_bytes())?;
        let layout = RecordLayout::read_from_bytes(&reply).ok();
        let (Some(layout), Some(file)) = (layout, file) else {
            return Err(BackEndError::Protocol {
                problem: "the record of the requests in flight is incomplete",
            });
        };
        Ok(RequestRecord { layout, file })
    }

    /// Returns whether the back end can continue the requests in a record.
    pub(crate) fn has_records(&self) -> bool {
        self.protocol_features & protocol::REQUEST_RECORD != 0
    }

    /// Starts to serve the queues. `features` are those that the driver has accepted, and `memory`
    /// is the guest memory with its version.
    pub(crate) fn start(
        &mut self,
        features: u64,
        memory: (&GuestMemory, u64),
        record: Option<&RequestRecord>,
        queues: &[ServedQueue<'_>],
    ) -> Result<(), BackEndError> {
        let features = features & self.features | HAS_PROTOCOL_FEATURES;
        let request = Request::AcceptFeatures;
        self.connection.tell(request, features.as_bytes(), &[])?;
        let (memory, version) = memory;
        if self.memory_version != Some(version) {
            self.pass_memory(memory, version)?;
        }
        let connection = &mut self.connection;
        // SPDK requires the sizes of all queues before anything else about them.
        for queue in queues {
            let size = QueueNumber {
                index: queue.index,
                number: queue.layout.size.into(),
            };
            connection.tell(Request::QueueSize, size.as_bytes(), &[])?;
        }
        if let Some(RequestRecord { layout, file }) = record {
            connection.tell(Request::Record, layout.as_bytes(), &[file.as_fd()])?;
        }
        self.may_have_requests = true;
        for queue in queues {
            start_queue(connection, queue)?;
        }
        let queues = queues.iter();
        self.enable(queues.map(|queue| (queue.index, queue.is_enabled)))
    }

    /// Passes the guest memory with this version. The back end may serve queues.
    fn pass_memory(&mut self, memory: &GuestMemory, version: u64) -> Result<(), BackEndError> {
        let images = memory.attached_files();
        let table = MemoryTable::of(memory, &images)?;
        let (payload, files) = (&table.payload, &table.files);
        self.connection.tell(Request::Memory, payload, files)?;
        self.memory_version = Some(version);
        Ok(())
    }

    /// Replaces the guest memory while the back end serves queues. Returns after the back end uses
    /// the new memory.
    pub(crate) fn replace_memory(
        &mut self,
        memory: &GuestMemory,
        version: u64,
    ) -> Result<(), BackEndError> {
        self.pass_memory(memory, version)?;
        self.connection.settle()
    }

    /// Returns whether the back end has received the guest memory with this version.
    pub(crate) fn has_memory(&self, version: u64) -> bool {
        self.memory_version == Some(version)
    }

    /// Enables or disables queues that the back end serves. It takes no requests from a disabled
    /// queue.
    pub(crate) fn enable(
        &mut self,
        queues: impl Iterator<Item = (u32, bool)>,
    ) -> Result<(), BackEndError> {
        for (index, is_enabled) in queues {
            let enable = QueueNumber {
                index,
                number: is_enabled.into(),
            };
            let request = Request::EnableQueue;
            self.connection.tell(request, enable.as_bytes(), &[])?;
        }
        self.connection.settle()
    }

    /// Stops to serve these queues, after the completion of all requests in flight. Returns the
    /// position of each queue.
    pub(crate) fn stop(
        &mut self,
        queues: impl Iterator<Item = u32>,
    ) -> Result<Vec<u16>, BackEndError> {
        let positions = queues.map(|index| {
            let queue = QueueNumber { index, number: 0 };
            let reply = self.connection.ask(Request::StopQueue, queue.as_bytes())?;
            let reply = QueueNumber::read_from_bytes(&reply).ok();
            let reply = reply.filter(|reply| reply.index == index);
            let position = reply.and_then(|reply| u16::try_from(reply.number).ok());
            position.ok_or(BackEndError::Protocol {
                problem: "the position of a queue is invalid",
            })
        });
        let positions = positions.collect::<Result<_, _>>()?;
        self.may_have_requests = false;
        Ok(positions)
    }
}

/// Passes a queue to the back end, which starts to serve it.
fn start_queue(connection: &mut Connection, queue: &ServedQueue<'_>) -> Result<(), BackEndError> {
    let ServedQueue { index, layout, .. } = *queue;
    let position = QueueNumber {
        index,
        number: queue.position.into(),
    };
    connection.tell(Request::QueuePosition, position.as_bytes(), &[])?;
    let addresses = QueueAddresses {
        index,
        flags: 0,
        descriptors: front_end_address(layout.descriptors),
        used: front_end_address(layout.used),
        available: front_end_address(layout.available),
        log: 0,
    };
    connection.tell(Request::QueueAddresses, addresses.as_bytes(), &[])?;
    let index = u64::from(index);
    for (request, event) in [
        (Request::QueueInterrupt, queue.interrupt),
        (Request::StartQueue, queue.notifications),
    ] {
        connection.tell(request, index.as_bytes(), &[descriptor_of(event)])?;
    }
    Ok(())
}

/// Returns the number in a reply.
fn number(reply: &[u8]) -> Result<u64, BackEndError> {
    u64::read_from_bytes(reply).map_err(|_| BackEndError::Protocol {
        problem: "a number has the wrong size",
    })
}
