//! A client connection.

use std::io::{self, ErrorKind, Write};
use std::mem;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_unix_socket::{
    MAX_PASSED_FILES, has_finished, has_hung_up, is_temporary, receive_with_files,
};
use rustix::event::PollFlags;

use crate::event_stream::{CONTENT_TYPE, EventStream};
use crate::http::{self, CONTINUE, MAX_REQUEST_SIZE, Parsed, Persistence, Request, Response};
use crate::routes::{AwaitedSnapshot, Outcome, SnapshotResponse};
use crate::upgraded_connection::Line;
use crate::{Problem, VmService, request_span};

/// The number of bytes to read at once.
const READ_SIZE: usize = 16 << 10;

/// The maximum number of requests of one client that the server answers before it continues with
/// the other clients and the VM.
const MAX_REQUESTS_PER_TURN: usize = 4;

/// The time that a client has to read the reason for a refusal and to close the connection.
const DISCARD_TIMEOUT: Duration = Duration::from_secs(2);

/// The maximum number of reads of discarded data before the server continues with other clients.
const MAX_DISCARDS_PER_TURN: usize = 16;

/// The reason for the refusal of a request whose files exceed the limit of this process.
const TOO_FEW_DESCRIPTORS: &str = "the process of the VM cannot receive the files of the request, \
     because it has too many open files";

/// A non-blocking connection. It has one request at a time: the next request is read after the
/// client has received the response. Files belong to the request whose bytes they arrived with.
#[derive(Debug)]
pub(crate) struct Connection {
    /// The socket.
    pub(crate) stream: UnixStream,
    /// The received bytes that have not been processed yet.
    incoming: Vec<u8>,
    /// The files that arrived with these bytes.
    files: Vec<OwnedFd>,
    /// The bytes that have not been sent yet.
    outgoing: Vec<u8>,
    /// What happens to the connection after they are sent.
    persistence: Persistence,
    /// Whether the client has received `100 Continue` for the current request.
    was_told_to_continue: bool,
    /// The event stream, if the client has requested one. The connection then accepts no other
    /// request.
    events: Option<EventStream>,
    /// The snapshot that the client waits for, if it has requested one. The next request is read
    /// after the snapshot is complete.
    awaited_snapshot: Option<AwaitedSnapshot>,
    /// Whether the next request was postponed, because the guest cannot be paused yet.
    is_postponed: bool,
    /// Whether the server has stopped before the end of the received requests.
    has_more_requests: bool,
    /// The time since which the server has been waiting for the client, if it is waiting.
    waiting_since: Instant,
    /// What happens to data of the client after the last response.
    remaining_input: RemainingInput,
}

/// What happens to data that a client sends after the last response.
///
/// A client that is still sending an invalid request learns of a closed connection first, and may
/// then not read the response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RemainingInput {
    /// The connection is closed without regard to it.
    Ignored,
    /// It is discarded once the response has been sent.
    ToDiscard,
    /// It is being discarded until this time.
    Discarding(Instant),
}

/// Whether a connection remains open.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Liveness {
    /// The connection waits for the client.
    Open,
    /// The connection has ended.
    Over,
}

/// The function that executes a request.
pub(crate) type Answer<'service> = dyn FnMut(&Request, Line<'_>) -> Outcome + 'service;

/// The next step on a connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Next {
    /// Send a response.
    Answer,
    /// Receive more of the request.
    Request,
    /// Repeat the request later.
    Repetition,
    /// Drop the connection, which another owner now uses.
    Nothing,
}

impl Connection {
    /// Returns a connection for the socket of a client.
    pub(crate) fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            incoming: Vec::new(),
            files: Vec::new(),
            outgoing: Vec::new(),
            persistence: Persistence::KeepAlive,
            was_told_to_continue: false,
            events: None,
            awaited_snapshot: None,
            is_postponed: false,
            has_more_requests: false,
            waiting_since: Instant::now(),
            remaining_input: RemainingInput::Ignored,
        })
    }

    /// Returns the events to poll for.
    pub(crate) fn awaited(&self) -> PollFlags {
        if self.has_output() {
            PollFlags::OUT
        } else if self.awaited_snapshot.is_some() {
            PollFlags::HUP
        } else {
            PollFlags::IN
        }
    }

    /// Returns whether there are bytes to send.
    fn has_output(&self) -> bool {
        !self.outgoing.is_empty()
    }

    /// Returns whether a response is outstanding. Event streams do not count, because their clients
    /// may never read.
    pub(crate) fn has_answer(&self) -> bool {
        self.is_postponed
            || self.awaited_snapshot.is_some()
            || self.has_output() && self.events.is_none()
    }

    /// Returns whether a request was postponed. The request is executed even if the client leaves,
    /// like all requests that were received completely, so there is no event to poll for.
    pub(crate) fn is_postponed(&self) -> bool {
        self.is_postponed
    }

    /// Returns whether the client has requested an event stream, and accepts the events.
    pub(crate) fn is_following(&self) -> bool {
        self.events.is_some() && !self.has_output()
    }

    /// Returns whether requests of the client have arrived that the server has not processed.
    /// There is no event to poll for.
    pub(crate) fn has_more_requests(&self) -> bool {
        self.has_more_requests
    }

    /// Returns the time since which the server has been waiting for the client: for a complete
    /// request, or for room for more output. A client that sends or receives only a few bytes does
    /// not change this time.
    ///
    /// Returns `None` if the client waits for the server.
    pub(crate) fn waiting_since(&self) -> Option<Instant> {
        let is_client_waiting = self.is_postponed
            || self.has_more_requests
            || self.awaited_snapshot.is_some()
            || self.is_following();
        (!is_client_waiting).then_some(self.waiting_since)
    }

    /// Returns the time at which the connection must be closed, if there is one.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        match self.remaining_input {
            RemainingInput::Discarding(deadline) => Some(deadline),
            RemainingInput::Ignored | RemainingInput::ToDiscard => None,
        }
    }

    /// Tells a client that has sent only a part of a request why its connection ends now.
    pub(crate) fn dismiss(mut self, problem: &Problem) {
        if !self.incoming.is_empty() && !self.has_output() {
            self.refuse(problem);
            // The client may have left.
            let _ = send(&mut self.stream, &mut self.outgoing);
        }
    }

    /// Sets the bytes to send next.
    fn begin_output(&mut self, bytes: Vec<u8>) {
        self.outgoing = bytes;
        self.waiting_since = Instant::now();
    }

    /// Sends as much output as the client accepts.
    fn send_output(&mut self) -> io::Result<()> {
        if self.has_output() {
            send(&mut self.stream, &mut self.outgoing)?;
            if !self.has_output() {
                self.waiting_since = Instant::now();
            }
        }
        Ok(())
    }

    /// Makes as much progress as possible without blocking, up to the maximum number of requests.
    /// `answer` executes the requests.
    pub(crate) fn advance(&mut self, answer: &mut Answer<'_>) -> Liveness {
        // A disconnected client is not an error of the server.
        self.try_advance(answer).unwrap_or(Liveness::Over)
    }

    /// Like [`Self::advance`], but fails if the client has disconnected.
    fn try_advance(&mut self, answer: &mut Answer<'_>) -> io::Result<Liveness> {
        let mut answered = 0_usize;
        self.has_more_requests = false;
        loop {
            self.send_output()?;
            if self.has_output() || self.awaited_snapshot.is_some() {
                return Ok(Liveness::Open);
            }
            if self.events.is_some() {
                return self.look_after_follower();
            }
            if self.persistence == Persistence::Close {
                return self.end();
            }
            if answered >= MAX_REQUESTS_PER_TURN && !self.incoming.is_empty() {
                self.has_more_requests = true;
                return Ok(Liveness::Open);
            }
            match self.answer_next(answer) {
                Next::Answer => {
                    answered = answered.saturating_add(1);
                    continue;
                }
                Next::Request => {}
                Next::Repetition => return Ok(Liveness::Open),
                // The connection has another owner.
                Next::Nothing => return Ok(Liveness::Over),
            }
            match self.receive() {
                Ok(0) => return Ok(Liveness::Over),
                Ok(_) if self.files.len() > MAX_PASSED_FILES => {
                    let detail = format!("a request can have at most {MAX_PASSED_FILES} files");
                    self.refuse(&http::malformed(detail));
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(Liveness::Open),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                // The bytes that came with the files are lost, but the client can learn the reason.
                Err(error) if error.kind() == ErrorKind::InvalidData => {
                    self.refuse(&Problem::new(ErrorCode::HostExhausted, TOO_FEW_DESCRIPTORS));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Answers an incomplete request with a problem, and ends the connection afterwards, because
    /// the start of the next request is unknown.
    fn refuse(&mut self, problem: &Problem) {
        self.incoming.clear();
        self.files.clear();
        self.persistence = Persistence::Close;
        self.remaining_input = RemainingInput::ToDiscard;
        self.begin_output(Response::problem(problem).to_bytes(self.persistence));
    }

    /// Ends the connection after the last response. If the client may still be sending a refused
    /// request, the rest is discarded first.
    fn end(&mut self) -> io::Result<Liveness> {
        let deadline = match self.remaining_input {
            RemainingInput::Ignored => return Ok(Liveness::Over),
            RemainingInput::ToDiscard => {
                self.stream.shutdown(Shutdown::Write)?;
                let now = Instant::now();
                let deadline = now.checked_add(DISCARD_TIMEOUT).unwrap_or(now);
                self.remaining_input = RemainingInput::Discarding(deadline);
                deadline
            }
            RemainingInput::Discarding(deadline) => deadline,
        };
        if deadline <= Instant::now() {
            return Ok(Liveness::Over);
        }
        for _ in 0..MAX_DISCARDS_PER_TURN {
            let received = self.receive();
            self.incoming.clear();
            self.files.clear();
            match received {
                Ok(0) => return Ok(Liveness::Over),
                Ok(_) => {}
                Err(error) if is_temporary(&error) => break,
                Err(error) => return Err(error),
            }
        }
        Ok(Liveness::Open)
    }

    /// Sends the response to a snapshot request if the snapshot is complete, and cancels the
    /// snapshot if the client wants this.
    pub(crate) fn answer_about_snapshot(&mut self, service: &mut dyn VmService) -> Liveness {
        let Some(awaited) = self.awaited_snapshot.take() else {
            return Liveness::Open;
        };
        let vm = &awaited.vm;
        if let Some(result) = service.take_snapshot(vm) {
            if awaited.response == SnapshotResponse::Stream {
                // The status was sent before the snapshot. The client detects a failure by the
                // missing end of the stream.
                if let Err(problem) = result {
                    request_span::end_interrupted(awaited.span, &problem);
                }
                // The end of the connection is the end of the stream.
                self.persistence = Persistence::Close;
                return Liveness::Over;
            }
            let response = match result {
                Ok(_) if awaited.response == SnapshotResponse::Vm => {
                    let vms = service.vms();
                    let migrated = vms.iter().find(|migrated| migrated.name == *vm);
                    migrated.map_or_else(
                        || Response::problem(&Problem::no_vm(vm)),
                        |migrated| Response::json(200, migrated),
                    )
                }
                Ok(snapshot) => Response::json(201, &snapshot),
                Err(problem) => Response::problem(&problem),
            };
            self.begin_output(response.to_bytes(self.persistence));
            request_span::end(awaited.span, &response);
            return Liveness::Open;
        }
        // The outcome of a handover must be taken even if nobody reads it. It would otherwise
        // prevent the next snapshot.
        let is_cancelled = awaited.is_cancelled_by(&self.stream);
        let is_too_late = is_cancelled && service.is_released(vm);
        self.awaited_snapshot = Some(AwaitedSnapshot {
            is_cancelled_too_late: is_too_late,
            ..awaited
        });
        if !is_cancelled || is_too_late {
            return Liveness::Open;
        }
        self.cancel_snapshot(service);
        // Requests that the client sent before the cancellation are not executed.
        self.persistence = Persistence::Close;
        if self.has_left() {
            return Liveness::Over;
        }
        let detail = "the client cancelled the migration, and the guest continues here";
        let response = Response::problem(&Problem::new(ErrorCode::MigrationInterrupted, detail));
        self.begin_output(response.to_bytes(self.persistence));
        Liveness::Open
    }

    /// Cancels the snapshot that the client waits for, if any. The connection must end afterwards.
    pub(crate) fn cancel_snapshot(&mut self, service: &mut dyn VmService) {
        if let Some(mut awaited) = self.awaited_snapshot.take() {
            service.cancel_snapshot(&awaited.vm);
            awaited.span.fail();
        }
    }

    /// Cancels the snapshot that the client waits for if the client has cancelled it. The next
    /// [`Self::advance`] then ends the connection.
    pub(crate) fn cancel_abandoned_snapshot(&mut self, service: &mut dyn VmService) {
        let awaited = self.awaited_snapshot.as_ref();
        if awaited.is_some_and(|awaited| awaited.is_cancelled_by(&self.stream)) {
            self.answer_about_snapshot(service);
        }
    }

    /// Returns whether the client waits for a snapshot.
    pub(crate) fn awaits_snapshot(&self) -> bool {
        self.awaited_snapshot.is_some()
    }

    /// Returns whether the client has closed the connection. A client that has only shut down its
    /// sending side still waits for the response.
    fn has_left(&self) -> bool {
        has_hung_up(&self.stream)
    }

    /// Returns whether the client waits for a snapshot, but has shut down its sending side. The
    /// connection must then be checked repeatedly for its end, because `poll` of macOS already
    /// reports the shutdown as `POLLHUP`.
    pub(crate) fn is_half_closed(&self) -> bool {
        self.awaits_snapshot() && has_finished(&self.stream) && !self.has_left()
    }

    /// Returns whether the connection waits for the outcome of a migration although the client has
    /// cancelled it. `poll` may report the end of the client again and again.
    pub(crate) fn is_cancelled_too_late(&self) -> bool {
        let awaited = self.awaited_snapshot.as_ref();
        awaited.is_some_and(|awaited| awaited.is_cancelled_too_late)
    }

    /// Returns whether the client waits for a VM that a migration has released.
    pub(crate) fn awaits_released_vm(&self, service: &dyn VmService) -> bool {
        let awaited = self.awaited_snapshot.as_ref();
        awaited.is_some_and(|awaited| service.is_released(&awaited.vm))
    }

    /// Sends new events, if the client has requested an event stream.
    pub(crate) fn send_events(&mut self, service: &dyn VmService) -> Liveness {
        self.try_send_events(service).unwrap_or(Liveness::Over)
    }

    /// Like [`Self::send_events`], but fails if the client has disconnected.
    fn try_send_events(&mut self, service: &dyn VmService) -> io::Result<Liveness> {
        let Some(events) = &self.events else {
            return Ok(Liveness::Open);
        };
        let Ok(log) = service.events(&events.vm) else {
            return Ok(Liveness::Over);
        };
        while !self.has_output() {
            let next = self.events.as_mut().and_then(|events| events.take(log));
            let Some(bytes) = next else {
                return Ok(if log.is_closed() {
                    Liveness::Over
                } else {
                    Liveness::Open
                });
            };
            self.begin_output(bytes);
            self.send_output()?;
        }
        Ok(Liveness::Open)
    }

    /// Detects whether the client of an event stream has disconnected. Received bytes and files are
    /// discarded.
    fn look_after_follower(&mut self) -> io::Result<Liveness> {
        let received = self.receive();
        self.incoming.clear();
        self.files.clear();
        match received {
            Ok(0) => Ok(Liveness::Over),
            Ok(_) => Ok(Liveness::Open),
            Err(error) if is_temporary(&error) => Ok(Liveness::Open),
            Err(error) => Err(error),
        }
    }

    /// Executes the next request if it is complete, and returns the next step.
    fn answer_next(&mut self, answer: &mut Answer<'_>) -> Next {
        match http::parse(&self.incoming) {
            Ok(Parsed::Request { request, length }) => {
                let line = Line {
                    stream: &self.stream,
                    received: self.incoming.get(length..).unwrap_or_default(),
                    files: mem::take(&mut self.files),
                };
                let outcome = answer(&request, line);
                self.is_postponed = matches!(outcome, Outcome::Postponed(_));
                if !self.is_postponed {
                    self.incoming.drain(..length);
                    self.was_told_to_continue = false;
                    self.persistence = request.persistence;
                }
                match outcome {
                    Outcome::Answered(response) => {
                        self.begin_output(if request.method == "HEAD" {
                            response.head(self.persistence)
                        } else {
                            response.to_bytes(self.persistence)
                        });
                    }
                    Outcome::HandedOver => return Next::Nothing,
                    Outcome::AwaitingSnapshot(awaited) => self.awaited_snapshot = Some(awaited),
                    Outcome::Following(events) => {
                        self.events = Some(events);
                        self.begin_output(Response::beginning_of(CONTENT_TYPE));
                    }
                    Outcome::Postponed(files) => {
                        self.files = files;
                        return Next::Repetition;
                    }
                }
            }
            Ok(Parsed::AwaitsContinue) if !self.was_told_to_continue => {
                self.was_told_to_continue = true;
                self.begin_output(CONTINUE.to_vec());
            }
            Ok(Parsed::AwaitsContinue | Parsed::Beginning) => return Next::Request,
            Err(problem) => self.refuse(&problem),
        }
        Next::Answer
    }

    /// Receives some bytes, and returns their number.
    fn receive(&mut self) -> io::Result<usize> {
        // The parser has already refused larger requests.
        debug_assert!(self.incoming.len() <= MAX_REQUEST_SIZE);
        let mut bytes = [0; READ_SIZE];
        let count = receive_with_files(&self.stream, &mut bytes, &mut self.files)?;
        if self.incoming.is_empty() {
            // The time without a request does not count for the next one.
            self.waiting_since = Instant::now();
        }
        self.incoming
            .extend_from_slice(bytes.get(..count).unwrap_or_default());
        Ok(count)
    }
}

/// Sends as much of `outgoing` as the socket accepts.
fn send(stream: &mut UnixStream, outgoing: &mut Vec<u8>) -> io::Result<()> {
    while !outgoing.is_empty() {
        match stream.write(outgoing) {
            Ok(count) => drop(outgoing.drain(..count)),
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
