//! The connections of a guest, and their scheduling.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use kiln_event_loop::{Source, Sources, Token};
use kiln_memory::{GuestMemory, IoBuffers};
use kiln_random::fill_now;
use kiln_units::ByteSize;
use kiln_unix_socket::{connect_now, has_hung_up};
use kiln_virtio::{Chain, QueueError};

use crate::VsockSettings;
use crate::activity::VsockCounters;
use crate::connection::{Connection, Next, Verdict};
use crate::greeting::{self, Greeting, Refusal};
use crate::packet::{HEADER_SIZE, Header, Operation, Ports};

/// The maximum number of connections, including those without a completed request line. This limits
/// the host memory that a guest can consume.
const MAX_CONNECTIONS: usize = 1024;

/// The maximum number of queued resets. At this limit, Kiln stops processing packets of the guest.
const MAX_RESETS: usize = 256;

/// The first host port for connections of host programs. Lower ports are available for the mapping
/// in the settings.
const FIRST_HOST_PORT: u32 = 1 << 30;

/// The first event token for connections.
const FIRST_TOKEN: u16 = 16;

/// The connections of a guest.
#[derive(Debug, Default)]
pub(crate) struct Connections {
    /// The connections. The index determines the event token.
    entries: Vec<Option<Entry>>,
    /// The indices of the connections that the guest knows.
    by_ports: BTreeMap<Ports, usize>,
    /// The indices of the connections that may have packets for the guest, in round-robin order.
    ready: VecDeque<usize>,
    /// The connections for which the guest must receive a reset.
    resets: VecDeque<Ports>,
    /// The counter for the assignment of host ports. After a restore, it begins at a random value.
    host_port_count: u32,
    /// The number of host programs that have arrived.
    arrival_count: u64,
    /// The counters of the device.
    counters: Arc<VsockCounters>,
}

/// A connection, or a host program without a completed request line.
#[derive(Debug)]
struct Entry {
    /// The stage.
    stage: Stage,
    /// Whether the index is in the `ready` queue.
    is_ready: bool,
    /// The host socket.
    stream: Arc<UnixStream>,
    /// The event source of the socket.
    source: Option<Source<Arc<UnixStream>>>,
}

/// The stage of a connection.
#[derive(Debug)]
enum Stage {
    /// The request line of the host program is not complete yet. The number is that of its arrival.
    Greeting(u64),
    /// The ports of both sides are known.
    Known(Box<Connection>),
}

impl Connections {
    /// Returns an empty set for a booted guest.
    pub(crate) fn new(counters: Arc<VsockCounters>) -> Self {
        Self {
            counters,
            ..Self::default()
        }
    }

    /// Returns an empty set for a restored guest.
    ///
    /// The guest may still send packets for connections from before the snapshot, and occupies
    /// their ports until its programs close them. The assignment of host ports therefore begins at
    /// a random port, so that conflicts are unlikely.
    pub(crate) fn after_restore(counters: Arc<VsockCounters>) -> Self {
        let mut count = [0; 4];
        // A fuzz target must know the ports, because it does not read the packets to the guest.
        if !cfg!(fuzzing) {
            // Without a random number, a few connections may fail, which is acceptable.
            let _ = fill_now(&mut count);
        }
        Self {
            host_port_count: u32::from_ne_bytes(count),
            ..Self::new(counters)
        }
    }

    /// Returns the number of connections that the guest knows.
    pub(crate) fn count(&self) -> u64 {
        // The conversion cannot fail, because of the limit on connections.
        u64::try_from(self.by_ports.len()).unwrap_or(u64::MAX)
    }

    /// Returns the event token of a connection.
    fn token(index: usize) -> Token {
        // The conversion cannot fail, because of the limit on connections.
        let index = u16::try_from(index).unwrap_or(u16::MAX);
        Token(FIRST_TOKEN.saturating_add(index))
    }

    /// Registers the event sources of all connections in a new task, which must then call
    /// [`Self::wake_all`].
    pub(crate) fn attach(&mut self, sources: &Sources) -> io::Result<()> {
        for (index, entry) in self.entries.iter_mut().enumerate() {
            if let Some(entry) = entry {
                let stream = Arc::clone(&entry.stream);
                entry.source = Some(sources.add_duplex(stream, Self::token(index))?);
            }
        }
        Ok(())
    }

    /// Processes the events that may have occurred while no task was active. This can shut down
    /// streams, for which only the thread of the task has the permission.
    pub(crate) fn wake_all(&mut self) {
        for index in 0..self.entries.len() {
            self.wake(index);
        }
    }

    /// Removes all event sources at the end of a task.
    pub(crate) fn detach(&mut self) {
        for entry in self.entries.iter_mut().flatten() {
            entry.source = None;
        }
    }

    /// Returns whether there may be packets for the guest.
    pub(crate) fn has_packets(&self) -> bool {
        !self.resets.is_empty() || !self.ready.is_empty()
    }

    /// Returns whether the limit of queued resets is reached.
    pub(crate) fn is_congested(&self) -> bool {
        self.resets.len() >= MAX_RESETS
    }

    /// Adds a new connection from a host program.
    pub(crate) fn add_host_program(
        &mut self,
        stream: UnixStream,
        settings: &VsockSettings,
        sources: &Sources,
    ) {
        let stream = Arc::new(stream);
        self.arrival_count = self.arrival_count.saturating_add(1);
        let stage = Stage::Greeting(self.arrival_count);
        let is_added = stream.set_nonblocking(true).is_ok()
            && self.add(Arc::clone(&stream), stage, settings, sources);
        if !is_added {
            greeting::refuse(&stream, Refusal::TooManyConnections);
        }
    }

    /// Returns the index for a new connection, or `None` if the limit is reached.
    ///
    /// At the limit, the connection replaces the oldest host program without a complete request
    /// line. Most programs send the line at once, and a silent one would otherwise keep its place
    /// forever.
    fn place(&mut self) -> Option<usize> {
        let free = self.entries.iter().position(Option::is_none);
        let index = free.unwrap_or(self.entries.len());
        if index < MAX_CONNECTIONS {
            return Some(index);
        }
        let entries = self.entries.iter().enumerate();
        let silent = entries.filter_map(|(index, entry)| match entry.as_ref()?.stage {
            Stage::Greeting(arrival) => Some((arrival, index)),
            Stage::Known(_) => None,
        });
        let (_, oldest) = silent.min()?;
        if let Some(Some(entry)) = self.entries.get(oldest) {
            greeting::refuse(&entry.stream, Refusal::TooManyConnections);
        }
        self.remove(oldest);
        Some(oldest)
    }

    /// Adds a connection. Returns `false` if the limit is reached.
    fn add(
        &mut self,
        stream: Arc<UnixStream>,
        stage: Stage,
        settings: &VsockSettings,
        sources: &Sources,
    ) -> bool {
        if !settings.descriptors.include(&*stream) {
            return false;
        }
        let Some(index) = self.place() else {
            return false;
        };
        let source = match sources.add_duplex(Arc::clone(&stream), Self::token(index)) {
            Ok(source) => source,
            Err(error) => {
                log::warn!("cannot register a vsock connection for events: {error}");
                return false;
            }
        };
        if let Stage::Known(connection) = &stage {
            self.by_ports.insert(connection.ports(), index);
        }
        let entry = Some(Entry {
            stage,
            is_ready: false,
            stream,
            source: Some(source),
        });
        match self.entries.get_mut(index) {
            Some(place) => *place = entry,
            None => self.entries.push(entry),
        }
        self.mark_ready(index);
        true
    }

    /// Processes an event with this token.
    pub(crate) fn wake_by_token(&mut self, token: Token) {
        if let Some(index) = token.0.checked_sub(FIRST_TOKEN) {
            self.wake(index.into());
        }
    }

    /// Processes an event of a connection. The connection may not exist any more.
    fn wake(&mut self, index: usize) {
        if let Some(Some(entry)) = self.entries.get_mut(index) {
            let verdict = match &mut entry.stage {
                Stage::Greeting(_) => Verdict::Keep,
                Stage::Known(connection) => connection.flush(),
            };
            self.follow(index, verdict);
        }
    }

    /// Adds a connection to the `ready` queue, unless it is in the queue already.
    fn mark_ready(&mut self, index: usize) {
        if let Some(Some(entry)) = self.entries.get_mut(index)
            && !entry.is_ready
        {
            entry.is_ready = true;
            self.ready.push_back(index);
        }
    }

    /// Applies a verdict to a connection.
    fn follow(&mut self, index: usize, verdict: Verdict) {
        match verdict {
            Verdict::Keep => {
                self.forget_ports_if_gone(index);
                self.mark_ready(index);
            }
            Verdict::Reset => {
                if let Some(ports) = self.remove(index) {
                    self.resets.push_back(ports);
                }
            }
            Verdict::Forget => {
                self.remove(index);
            }
        }
    }

    /// Releases the ports of a connection that the guest has closed, so that the guest can reuse
    /// them.
    fn forget_ports_if_gone(&mut self, index: usize) {
        if let Some(Some(entry)) = self.entries.get(index)
            && let Stage::Known(connection) = &entry.stage
            && connection.is_gone_for_guest()
            && self.by_ports.get(&connection.ports()) == Some(&index)
        {
            self.by_ports.remove(&connection.ports());
        }
    }

    /// Removes a connection. Returns its ports, if they were known.
    fn remove(&mut self, index: usize) -> Option<Ports> {
        let entry = self.entries.get_mut(index)?.take()?;
        if entry.is_ready {
            self.ready.retain(|ready| *ready != index);
        }
        let Stage::Known(connection) = entry.stage else {
            return None;
        };
        let ports = connection.ports();
        if self.by_ports.get(&ports) == Some(&index) {
            self.by_ports.remove(&ports);
        }
        Some(ports)
    }

    /// Processes a packet from the guest.
    ///
    /// # Errors
    ///
    /// Fails if the header is incomplete, or if the packet is not in RAM.
    pub(crate) fn take_packet(
        &mut self,
        chain: &Chain,
        memory: &GuestMemory,
        list: &mut IoBuffers,
        settings: &VsockSettings,
        sources: &Sources,
    ) -> Result<(), QueueError> {
        let mut data = chain.readable();
        let header: Header = data.read(memory)?;
        if memory.check_content().is_err() {
            // The memory of the guest could not be loaded. The header may contain zeros instead of
            // its content, and the guest will be ended.
            return Ok(());
        }
        if !header.is_from_guest(settings.guest_cid.0) {
            log::debug!("the guest sent a vsock packet with a wrong source or destination CID");
            return Ok(());
        }
        let ports = header.ports_from_guest();
        let size = ByteSize::from_bytes(header.size.into());
        let data = data.take(size)?;
        if let Some(index) = self.by_ports.get(&ports).copied() {
            if let Some(Some(entry)) = self.entries.get_mut(index)
                && let Stage::Known(connection) = &mut entry.stage
            {
                let verdict = connection.take_packet(&header, data, memory, list)?;
                if header.operation() == Some(Operation::Data) && verdict != Verdict::Reset {
                    self.counters.sent.add(header.size.into());
                }
                self.follow(index, verdict);
            }
            return Ok(());
        }
        let is_accepted = match header.operation() {
            // The connection does not exist, so there is nothing to reset.
            Some(Operation::Reset) => true,
            Some(Operation::Request) => self.connect_to_host(&header, settings, sources),
            _ => false,
        };
        if !is_accepted {
            self.resets.push_back(ports);
        }
        Ok(())
    }

    /// Connects the guest to a host program. Returns whether the connection was established.
    fn connect_to_host(
        &mut self,
        request: &Header,
        settings: &VsockSettings,
        sources: &Sources,
    ) -> bool {
        let port = request.ports_from_guest().host;
        let Some(path) = settings.host_ports.get(&port) else {
            self.counters.exit_report.record(port);
            log::debug!("the guest requested vsock port {port}, which is not configured");
            return false;
        };
        match connect_now(path) {
            Ok(socket) => {
                let stream = Arc::new(UnixStream::from(socket));
                let connection = Connection::from_guest(Arc::clone(&stream), request);
                let stage = Stage::Known(Box::new(connection));
                let is_added = self.add(stream, stage, settings, sources);
                self.counters.begun_by_guest.add(is_added.into());
                is_added
            }
            Err(error) => {
                log::debug!("cannot connect the guest to {}: {error}", path.display());
                false
            }
        }
    }

    /// Writes the next packet for the guest to a descriptor chain. Returns the size of the packet,
    /// or `None` if there is no packet.
    ///
    /// # Errors
    ///
    /// Fails if the chain is too short for a header and at least one byte of data, or is not in
    /// RAM.
    pub(crate) fn next_packet(
        &mut self,
        chain: &Chain,
        memory: &GuestMemory,
        list: &mut IoBuffers,
        guest_cid: u32,
    ) -> Result<Option<u32>, QueueError> {
        let mut room = chain.writable();
        let mut header_room = room.take(HEADER_SIZE)?;
        if room.size() == ByteSize::ZERO {
            // Such a chain could never receive data.
            return Err(QueueError::BuffersTooShort {
                needed: HEADER_SIZE
                    .checked_add(ByteSize::from_bytes(1))
                    .unwrap_or(HEADER_SIZE),
                size: HEADER_SIZE,
            });
        }
        let Some(header) = self.next_header(guest_cid, |connection| connection.next(room, list))?
        else {
            return Ok(None);
        };
        header_room.write(memory, &header)?;
        let size = HEADER_SIZE.checked_add(ByteSize::from_bytes(header.size.into()));
        // The conversion cannot fail, because a chain is smaller than 4 GiB.
        Ok(size.and_then(|size| u32::try_from(size.as_u64()).ok()))
    }

    /// Returns the header of the next packet. `next` reads the data into guest memory.
    fn next_header(
        &mut self,
        guest_cid: u32,
        mut next: impl FnMut(&mut Connection) -> Result<Next, QueueError>,
    ) -> Result<Option<Header>, QueueError> {
        loop {
            if let Some(ports) = self.resets.pop_front() {
                return Ok(Some(Header::to_guest(guest_cid, ports, Operation::Reset)));
            }
            let Some(index) = self.ready.pop_front() else {
                return Ok(None);
            };
            let Some(Some(entry)) = self.entries.get_mut(index) else {
                continue;
            };
            entry.is_ready = false;
            let Stage::Known(connection) = &mut entry.stage else {
                self.greet(index);
                continue;
            };
            match next(connection)? {
                Next::Packet(operation, flags, size) => {
                    let header = Header::to_guest(guest_cid, connection.ports(), operation)
                        .with_content(flags, size)
                        .with_credit(connection.tell_credit());
                    self.counters.received.add(size.into());
                    // The connection may have more packets, but the others come first.
                    self.mark_ready(index);
                    return Ok(Some(header));
                }
                Next::Nothing => {}
                Next::Failed => self.follow(index, Verdict::Reset),
            }
        }
    }

    /// Processes the request line of a host program.
    fn greet(&mut self, index: usize) {
        let Some(Some(entry)) = self.entries.get(index) else {
            return;
        };
        let stream = Arc::clone(&entry.stream);
        match Greeting::read(&stream) {
            Greeting::Incomplete => {}
            Greeting::Gone => {
                self.remove(index);
            }
            Greeting::Invalid => {
                greeting::refuse(&stream, Refusal::InvalidRequest);
                self.remove(index);
            }
            // The event for its end came before this request, so no other event will follow.
            Greeting::Port(_) if has_hung_up(&stream) => {
                self.remove(index);
            }
            Greeting::Port(guest) => {
                let host = self.free_host_port(guest);
                let ports = Ports { host, guest };
                let connection = Connection::from_host(stream, ports);
                if let Some(Some(entry)) = self.entries.get_mut(index) {
                    entry.stage = Stage::Known(Box::new(connection));
                    self.by_ports.insert(ports, index);
                    self.counters.begun_by_host.increment();
                    self.mark_ready(index);
                }
            }
        }
    }

    /// Returns a host port without a connection to this guest port.
    fn free_host_port(&mut self, guest: u32) -> u32 {
        loop {
            let host = FIRST_HOST_PORT | (self.host_port_count % FIRST_HOST_PORT);
            self.host_port_count = self.host_port_count.wrapping_add(1);
            // The loop terminates, because there are fewer connections than ports.
            if !self.by_ports.contains_key(&Ports { host, guest }) {
                return host;
            }
        }
    }
}
