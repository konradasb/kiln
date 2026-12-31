//! A connected back end, as a sequence of exchanges.

use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

use kiln_event::Event;
use kiln_memory::GuestMemory;
use kiln_virtio::QueueLayout;
use zerocopy::{FromBytes, IntoBytes};

use crate::BackEndError;
use crate::connection::Connection;
use crate::memory_table::{MemoryTable, front_end_address};
use crate::memory_updates::MemoryUse;
use crate::message::{
    ConfigurationPart, HAS_PROTOCOL_FEATURES, LOGS_USED_RING, LOGS_WRITES, LogPlace,
    QueueAddresses, QueueNumber, RecordLayout, Request, protocol,
};

/// The error for a back end that cannot log its writes to the guest memory.
pub(crate) const NO_WRITE_LOG: BackEndError = BackEndError::Unsupported {
    what: "a log of its memory writes (`VHOST_F_LOG_ALL` and `VHOST_USER_PROTOCOL_F_LOG_SHMFD`)",
};

/// A back end that has agreed on the features of the protocol.
#[derive(Debug)]
pub(crate) struct BackEnd {
    /// The connection.
    pub(crate) connection: Connection,
    /// The features of the device.
    pub(crate) features: u64,
    /// The selected features of the protocol.
    pub(crate) protocol_features: u64,
    /// The maximum number of queues, if the back end reports it.
    pub(crate) max_queue_count: Option<u64>,
    /// The features of the device that the back end was told to use.
    accepted: u64,
    /// The use of the guest memory that the back end was told.
    memory_use: Option<MemoryUse>,
    /// Whether the back end has the write log for the current memory table.
    has_log: bool,
    /// Whether the back end may have taken requests since the last stop.
    pub(crate) may_have_requests: bool,
}

/// A connection to a back end that has not answered yet. A process can listen long before it
/// answers, for example while it opens its disks.
#[derive(Debug)]
pub(crate) struct ContactedBackEnd {
    /// The connection.
    connection: Connection,
    /// The time limit for the first answer.
    deadline: Instant,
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
    pub(crate) notifications: &'a Event,
    /// Interrupts the guest.
    pub(crate) interrupt: &'a Event,
    /// Whether the driver uses the queue.
    pub(crate) is_enabled: bool,
}

impl ContactedBackEnd {
    /// Sends the first request over a new connection.
    pub(crate) fn contact(mut connection: Connection) -> Result<Self, BackEndError> {
        connection.tell(Request::Begin, &[], &[])?;
        let deadline = connection.begin_exchange(Request::Features)?;
        Ok(Self {
            connection,
            deadline,
        })
    }

    /// Waits for the first answer, but no longer than `time`. Returns whether it has arrived.
    ///
    /// # Errors
    ///
    /// Fails if the connection has failed, or if the time limit for the answer is over.
    pub(crate) fn has_answered_within(&self, time: Duration) -> Result<bool, BackEndError> {
        let now = Instant::now();
        let end = now.checked_add(time).unwrap_or(now);
        if self.connection.has_answer_by(end)? {
            return Ok(true);
        }
        if now < self.deadline {
            return Ok(false);
        }
        Err(BackEndError::Timeout {
            request: Request::Features.name(),
        })
    }

    /// Limits the duration of the whole handshake, including the first answer.
    pub(crate) fn finish_by(&mut self, end: Option<Instant>) {
        self.connection.finish_by(end);
        self.deadline = end.unwrap_or(self.deadline);
    }
}

impl BackEnd {
    /// Agrees on the features of the protocol over a new connection.
    pub(crate) fn negotiate(connection: Connection) -> Result<Self, BackEndError> {
        Self::negotiate_with(ContactedBackEnd::contact(connection)?)
    }

    /// Agrees on the features of the protocol. Waits for the first answer if necessary.
    pub(crate) fn negotiate_with(contacted: ContactedBackEnd) -> Result<Self, BackEndError> {
        let ContactedBackEnd {
            mut connection,
            deadline,
        } = contacted;
        let reply = connection.receive_reply(Request::Features, deadline)?;
        let features = number(&reply.payload)?;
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
            accepted: 0,
            memory_use: None,
            has_log: false,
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

    /// Returns whether the back end can log its writes to the guest memory.
    pub(crate) fn can_log_writes(&self) -> bool {
        self.features & LOGS_WRITES != 0 && self.protocol_features & protocol::WRITE_LOG != 0
    }

    /// Returns whether the back end logs its writes.
    fn logs_writes(&self) -> bool {
        self.memory_use.is_some_and(|memory| memory.is_logged)
    }

    /// Starts to serve the queues. `features` are those that the driver has accepted, and `memory`
    /// is the guest memory with its use.
    pub(crate) fn start(
        &mut self,
        features: u64,
        memory: (&GuestMemory, MemoryUse),
        record: Option<&RequestRecord>,
        queues: &[ServedQueue<'_>],
    ) -> Result<(), BackEndError> {
        self.accepted = features & self.features | HAS_PROTOCOL_FEATURES;
        let (memory, usage) = memory;
        self.accept_features(usage.is_logged)?;
        self.pass_memory(memory, usage)?;
        self.memory_use = Some(usage);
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
            start_queue(connection, queue, usage.is_logged)?;
        }
        let queues = queues.iter();
        self.enable(queues.map(|queue| (queue.index, queue.is_enabled)))
    }

    /// Tells the back end which features to use, and whether to log its writes.
    fn accept_features(&mut self, is_logged: bool) -> Result<(), BackEndError> {
        if is_logged && !self.can_log_writes() {
            return Err(NO_WRITE_LOG);
        }
        let log = if is_logged { LOGS_WRITES } else { 0 };
        let features = self.accepted | log;
        let request = Request::AcceptFeatures;
        self.connection.tell(request, features.as_bytes(), &[])
    }

    /// Passes the table of the guest memory and the write log, unless the back end has them. Some
    /// back ends lose the log with each new table.
    fn pass_memory(&mut self, memory: &GuestMemory, usage: MemoryUse) -> Result<(), BackEndError> {
        if self.memory_use.map(|usage| usage.table) != Some(usage.table) {
            let images = memory.attached_files();
            let table = MemoryTable::of(memory, &images)?;
            let (payload, files) = (&table.payload, &table.files);
            self.has_log = false;
            self.connection.tell(Request::Memory, payload, files)?;
        }
        if usage.is_logged && !self.has_log {
            let log = memory.write_log().ok_or(BackEndError::PrivateMemory)?;
            let place = LogPlace {
                size: log.size().as_u64(),
                position: 0,
            };
            let (request, file) = (Request::WriteLog, log.file().as_fd());
            let passed = self.connection.pass_file(request, place.as_bytes(), file);
            passed?;
            self.has_log = true;
        }
        Ok(())
    }

    /// Changes the use of the guest memory while the back end serves these queues. Returns after
    /// the back end has changed it.
    pub(crate) fn change_memory(
        &mut self,
        memory: &GuestMemory,
        usage: MemoryUse,
        queues: impl Iterator<Item = (u32, QueueLayout)>,
    ) -> Result<(), BackEndError> {
        let logged_before = self.logs_writes();
        let is_new_table = self.memory_use.map(|usage| usage.table) != Some(usage.table);
        self.pass_memory(memory, usage)?;
        if usage.is_logged != logged_before {
            self.accept_features(usage.is_logged)?;
            for (index, layout) in queues {
                pass_addresses(&mut self.connection, index, layout, usage.is_logged)?;
            }
        }
        self.connection.settle()?;
        self.memory_use = Some(usage);
        if logged_before
            && is_new_table
            && let Some(log) = memory.write_log()
        {
            // The back end may have written before it received the log again.
            log.count_all_as_written();
        }
        Ok(())
    }

    /// Returns whether the back end uses the guest memory in this way.
    pub(crate) fn uses_memory_as(&self, usage: MemoryUse) -> bool {
        self.memory_use == Some(usage)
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

/// Passes the addresses of a queue to the back end, and whether it has to log its writes there.
fn pass_addresses(
    connection: &mut Connection,
    index: u32,
    layout: QueueLayout,
    is_logged: bool,
) -> Result<(), BackEndError> {
    let addresses = QueueAddresses {
        index,
        flags: if is_logged { LOGS_USED_RING } else { 0 },
        descriptors: front_end_address(layout.descriptors),
        used: front_end_address(layout.used),
        available: front_end_address(layout.available),
        log: layout.used.as_u64(),
    };
    connection.tell(Request::QueueAddresses, addresses.as_bytes(), &[])
}

/// Passes a queue to the back end, which starts to serve it.
fn start_queue(
    connection: &mut Connection,
    queue: &ServedQueue<'_>,
    is_logged: bool,
) -> Result<(), BackEndError> {
    let ServedQueue { index, layout, .. } = *queue;
    let position = QueueNumber {
        index,
        number: queue.position.into(),
    };
    connection.tell(Request::QueuePosition, position.as_bytes(), &[])?;
    pass_addresses(connection, index, layout, is_logged)?;
    let index = u64::from(index);
    for (request, event) in [
        (Request::QueueInterrupt, queue.interrupt),
        (Request::StartQueue, queue.notifications),
    ] {
        connection.tell(request, index.as_bytes(), &[event.as_fd()])?;
    }
    Ok(())
}

/// Returns the number in a reply.
pub(crate) fn number(reply: &[u8]) -> Result<u64, BackEndError> {
    u64::read_from_bytes(reply).map_err(|_| BackEndError::Protocol {
        problem: "a number has the wrong size",
    })
}
