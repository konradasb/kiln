//! The connection to a back end: two sockets, one for each direction of requests.
//!
//! Both sockets are non-blocking, and each exchange has a time limit. While the front end waits for
//! a reply, it also answers requests of the back end. Otherwise both sides could wait for each
//! other.

use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_event_loop::Progress;
use kiln_unix_socket::{connect_now, is_temporary, receive_with_files};
use rustix::event::{PollFd, PollFlags};
use zerocopy::{FromBytes, IntoBytes};

use crate::BackEndError;
use crate::message::{Answer, CONFIGURATION_CHANGED, Header, Request};
use crate::transfer::{Message, receive, send, socket_pair, wait};

/// The time limit for an exchange. A back end may have to complete all requests in flight before it
/// replies.
pub(crate) const TIME_LIMIT: Duration = Duration::from_secs(10);

/// The maximum number of files in a reply.
const MAX_FILES: usize = 1;

/// The maximum number of requests of the back end that are answered in one turn. A back end that
/// sends them without a pause cannot occupy the thread forever.
const MAX_REQUESTS: usize = 64;

/// A connection to a back end.
#[derive(Debug)]
pub(crate) struct Connection {
    /// The socket for requests of the front end.
    socket: Arc<UnixStream>,
    /// The socket for requests of the back end, if it supports them.
    requests: Option<Arc<UnixStream>>,
    /// Whether the back end reports the result of each request.
    has_results: bool,
    /// Whether the back end has reported a change of the configuration space.
    is_changed: bool,
    /// The time limit for an exchange.
    time_limit: Duration,
    /// The time limit for a sequence of exchanges.
    end: Option<Instant>,
}

impl Connection {
    /// Connects to the socket of a back end.
    pub(crate) fn open(path: &Path) -> Result<Self, BackEndError> {
        let socket = connect_now(path).map_err(BackEndError::Connect)?;
        Ok(Self::new(socket.into(), TIME_LIMIT))
    }

    /// Returns a connection over a non-blocking socket.
    pub(crate) fn new(socket: UnixStream, time_limit: Duration) -> Self {
        Self {
            socket: Arc::new(socket),
            requests: None,
            has_results: false,
            is_changed: false,
            time_limit,
            end: None,
        }
    }

    /// Tells the back end that the front end sends no more requests, upon which it has to close the
    /// connection.
    pub(crate) fn give_up(self) -> LostConnection {
        // This fails only if the back end has closed the connection already.
        let _ = self.socket.shutdown(Shutdown::Write);
        LostConnection {
            socket: self.socket,
        }
    }

    /// Limits the duration of all following exchanges together, until the next call.
    pub(crate) fn finish_by(&mut self, end: Option<Instant>) {
        self.end = end;
    }

    /// Returns the socket for requests of the front end.
    pub(crate) fn socket(&self) -> &Arc<UnixStream> {
        &self.socket
    }

    /// Returns the socket for requests of the back end, if it supports them.
    pub(crate) fn request_socket(&self) -> Option<&Arc<UnixStream>> {
        self.requests.as_ref()
    }

    /// Expects a result for each request from now on.
    pub(crate) fn expect_results(&mut self) {
        self.has_results = true;
    }

    /// Creates the socket for requests of the back end, and passes it.
    pub(crate) fn accept_requests(&mut self) -> Result<(), BackEndError> {
        let (own, other) = socket_pair().map_err(BackEndError::Connection)?;
        self.tell(Request::BackEndSocket, &[], &[other.as_fd()])?;
        self.requests = Some(Arc::new(own));
        Ok(())
    }

    /// Sends a request without a reply. Waits for the result if the back end reports it.
    pub(crate) fn tell(
        &mut self,
        request: Request,
        payload: &[u8],
        files: &[BorrowedFd<'_>],
    ) -> Result<(), BackEndError> {
        let answer = if self.has_results {
            Answer::Needed
        } else {
            Answer::NotNeeded
        };
        let deadline = self.send(request, answer, payload, files)?;
        if answer == Answer::NotNeeded {
            return Ok(());
        }
        let result = self.receive_reply(request, deadline)?;
        match u64::read_from_bytes(&result.payload) {
            Ok(0) => Ok(()),
            Ok(_) => Err(BackEndError::Rejected {
                request: request.name(),
            }),
            Err(_) => Err(BackEndError::Protocol {
                problem: "a result has the wrong size",
            }),
        }
    }

    /// Sends a request with a reply, and returns the payload of the reply.
    pub(crate) fn ask(
        &mut self,
        request: Request,
        payload: &[u8],
    ) -> Result<Vec<u8>, BackEndError> {
        Ok(self.ask_for_file(request, payload)?.0)
    }

    /// Passes a file with a request that has a reply. The content of the reply is ignored, because
    /// it differs between back ends.
    pub(crate) fn pass_file(
        &mut self,
        request: Request,
        payload: &[u8],
        file: BorrowedFd<'_>,
    ) -> Result<(), BackEndError> {
        self.exchange(request, payload, &[file])?;
        Ok(())
    }

    /// Like [`Self::ask`], and also returns the file of the reply, if there is one.
    pub(crate) fn ask_for_file(
        &mut self,
        request: Request,
        payload: &[u8],
    ) -> Result<(Vec<u8>, Option<OwnedFd>), BackEndError> {
        let mut reply = self.exchange(request, payload, &[])?;
        Ok((reply.payload, reply.files.pop()))
    }

    /// Sends a request that has a reply, and returns the reply.
    pub(crate) fn exchange(
        &mut self,
        request: Request,
        payload: &[u8],
        files: &[BorrowedFd<'_>],
    ) -> Result<Message, BackEndError> {
        let deadline = self.send(request, Answer::NotNeeded, payload, files)?;
        self.receive_reply(request, deadline)
    }

    /// Sends a request that has a reply, for [`Self::receive_reply`]. Returns the deadline for the
    /// reply.
    pub(crate) fn begin_exchange(&mut self, request: Request) -> Result<Instant, BackEndError> {
        self.send(request, Answer::NotNeeded, &[], &[])
    }

    /// Waits until the back end has sent something or closed the connection, or until this time.
    /// Returns whether it has.
    pub(crate) fn has_answer_by(&self, end: Instant) -> Result<bool, BackEndError> {
        let mut files = [PollFd::new(&*self.socket, PollFlags::IN)];
        wait(&mut files, end).map_err(BackEndError::Connection)?;
        Ok(!files[0].revents().is_empty())
    }

    /// Waits until the back end has executed all requests, if it does not report their results.
    pub(crate) fn settle(&mut self) -> Result<(), BackEndError> {
        if !self.has_results {
            self.ask(Request::Features, &[])?;
        }
        Ok(())
    }

    /// Checks whether the connection is still open. The back end sends nothing without a request.
    pub(crate) fn check(&self) -> Result<(), BackEndError> {
        let mut byte = [0];
        match receive_with_files(&*self.socket, &mut byte, &mut Vec::new()) {
            Ok(0) => Err(BackEndError::Closed),
            Ok(_) => Err(BackEndError::Protocol {
                problem: "a reply without a request",
            }),
            Err(error) if is_temporary(&error) => Ok(()),
            Err(error) => Err(BackEndError::Connection(error)),
        }
    }

    /// Returns whether the back end has reported a change of the configuration space since the last
    /// call.
    pub(crate) fn take_change(&mut self) -> bool {
        std::mem::take(&mut self.is_changed)
    }

    /// Returns whether the next call of [`Self::take_change`] returns `true`.
    pub(crate) fn has_change(&self) -> bool {
        self.is_changed
    }

    /// Answers the pending requests of the back end, up to [`MAX_REQUESTS`]. Returns whether there
    /// may be more.
    pub(crate) fn answer_requests(&mut self) -> Progress {
        self.answer_requests_until(self.deadline())
    }

    /// Like [`Self::answer_requests`], but with this time limit for all requests together. A back
    /// end can send each request byte by byte.
    fn answer_requests_until(&mut self, deadline: Instant) -> Progress {
        for _ in 0..MAX_REQUESTS {
            let Some(socket) = self.requests.clone() else {
                return Progress::Waiting;
            };
            match self.answer_request(&socket, deadline) {
                Ok(true) => {}
                Ok(false) => return Progress::Waiting,
                Err(error) => {
                    log::warn!("cannot receive further requests of a vhost-user back end: {error}");
                    self.requests = None;
                }
            }
        }
        Progress::More
    }

    /// Answers one request of the back end. Returns `false` if there is none.
    fn answer_request(
        &mut self,
        socket: &UnixStream,
        deadline: Instant,
    ) -> Result<bool, BackEndError> {
        let mut byte = [0];
        match rustix::net::recv(socket, &mut byte, rustix::net::RecvFlags::PEEK) {
            Ok((0, _)) => {
                // The back end no longer needs the socket.
                self.requests = None;
                return Ok(false);
            }
            Ok(_) => {}
            Err(error) if is_temporary(&error.into()) => return Ok(false),
            Err(error) => return Err(BackEndError::Connection(error.into())),
        }
        let message = receive(socket, deadline, "a request", |_| Ok(()))?;
        let request = message.header.request;
        let is_known = request == CONFIGURATION_CHANGED;
        self.is_changed |= is_known;
        if message.header.needs_reply() {
            let result = u64::from(!is_known);
            let header = Header::of_reply(request, SIZE_OF_RESULT);
            let reply = [header.as_bytes(), result.as_bytes()].concat();
            send(socket, &reply, &[], deadline, "a request")?;
        }
        Ok(true)
    }

    /// Returns the end of an exchange that begins now.
    fn deadline(&self) -> Instant {
        let now = Instant::now();
        let deadline = now.checked_add(self.time_limit).unwrap_or(now);
        self.end.map_or(deadline, |end| deadline.min(end))
    }

    /// Sends a request, and returns the deadline for the reply.
    fn send(
        &mut self,
        request: Request,
        answer: Answer,
        payload: &[u8],
        files: &[BorrowedFd<'_>],
    ) -> Result<Instant, BackEndError> {
        let deadline = self.deadline();
        // All payloads are small.
        let size = u32::try_from(payload.len()).unwrap_or(u32::MAX);
        let header = Header::of_request(request.number(), answer, size);
        let message = [header.as_bytes(), payload].concat();
        send(&self.socket, &message, files, deadline, request.name())?;
        Ok(deadline)
    }

    /// Receives the reply to a request.
    pub(crate) fn receive_reply(
        &mut self,
        request: Request,
        deadline: Instant,
    ) -> Result<Message, BackEndError> {
        let socket = Arc::clone(&self.socket);
        let message = receive(&socket, deadline, request.name(), |socket| {
            self.answer_until_readable(socket, deadline)
        })?;
        if !message.header.is_reply_to(request.number()) {
            return Err(BackEndError::Protocol {
                problem: "the reply to another request",
            });
        }
        if message.files.len() > MAX_FILES {
            return Err(BackEndError::Protocol {
                problem: "a reply has several files",
            });
        }
        Ok(message)
    }

    /// Answers requests of the back end until the other socket is readable, or until the deadline.
    fn answer_until_readable(
        &mut self,
        socket: &UnixStream,
        deadline: Instant,
    ) -> Result<(), BackEndError> {
        while let Some(requests) = self.requests.clone()
            && Instant::now() < deadline
        {
            let mut files = [
                PollFd::new(socket, PollFlags::IN),
                PollFd::new(&*requests, PollFlags::IN),
            ];
            wait(&mut files, deadline).map_err(BackEndError::Connection)?;
            let [socket, requests] = files.map(|file| !file.revents().is_empty());
            if socket || !requests {
                break;
            }
            self.answer_requests_until(deadline);
        }
        Ok(())
    }
}

/// The size of the result of a request.
const SIZE_OF_RESULT: u32 = 8;

/// The connection to a back end that no longer serves the device. The process may still run and
/// access the guest memory, for example if it did not reply in time.
#[derive(Debug)]
pub(crate) struct LostConnection {
    /// The socket for requests of the front end, without its sending half.
    socket: Arc<UnixStream>,
}

impl LostConnection {
    /// Waits until the back end has closed its socket, or until the deadline. Returns whether it
    /// has.
    pub(crate) fn wait_until_closed(&self, deadline: Instant) -> bool {
        loop {
            let mut files = [PollFd::new(&self.socket, PollFlags::HUP)];
            // The remaining errors are caused by invalid arguments, and these are valid.
            let result = wait(&mut files, deadline);
            if result.is_ok() && files[0].revents().contains(PollFlags::HUP) {
                return true;
            }
            if result.is_err() || Instant::now() >= deadline {
                return false;
            }
        }
    }
}
