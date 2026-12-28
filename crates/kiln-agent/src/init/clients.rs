//! The clients that attach to the program of the guest.
//!
//! A thread of the server receives the request of a client, and passes the connection to the
//! supervisor, which transfers the data. One client can be attached at a time. The supervisor waits
//! for the files of the program and for a new client at once, so a pipe announces each client.

use std::fs::File;
use std::io::{self, ErrorKind, PipeReader, PipeWriter, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kiln_agent_protocol::{Reason, Start, TerminalSize};

use crate::service::ServiceError;

/// The time for the previous client to leave. The supervisor learns of a closed connection at about
/// the same time as the server learns of the next one.
const LEAVE_TIMEOUT: Duration = Duration::from_secs(1);

/// A client that communicates with the program.
#[derive(Debug)]
pub(crate) struct Attachment {
    /// The connection.
    pub(crate) connection: File,
    /// The size of the client's terminal, or `None` without one.
    pub(crate) terminal: Option<TerminalSize>,
    /// The place of the client, which is free after a drop.
    _place: TakenPlace,
}

/// The state of the only place for a client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Place {
    /// The program waits for the client that starts it.
    Reserved,
    /// A client is attached.
    Taken,
    /// The program runs without a client.
    Free,
}

/// The place, and the notification of its changes.
#[derive(Debug)]
struct SharedPlace {
    /// The state.
    state: Mutex<Place>,
    /// The notification that the place is free.
    freed: Condvar,
}

impl SharedPlace {
    /// Locks the state. It has no invariants that a panic of another thread could violate.
    fn lock(&self) -> MutexGuard<'_, Place> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The place of an attached client. It becomes free on drop.
#[derive(Debug)]
struct TakenPlace(Arc<SharedPlace>);

impl Drop for TakenPlace {
    fn drop(&mut self) {
        *self.0.lock() = Place::Free;
        self.0.freed.notify_one();
    }
}

/// The entrance for clients, which the threads of the server share.
#[derive(Debug)]
pub(crate) struct Entrance {
    /// The place for a client.
    place: Arc<SharedPlace>,
    /// The channel to the supervisor.
    sender: Sender<Attachment>,
    /// The pipe that announces each client with one byte.
    announcements: PipeWriter,
}

/// The new clients, for the supervisor. The file is readable when a client has arrived.
#[derive(Debug)]
pub(crate) struct Arrivals {
    /// The channel from the server.
    receiver: Receiver<Attachment>,
    /// The other end of the pipe.
    announcements: PipeReader,
}

/// Returns the connection between the server and the supervisor of a program that starts at this
/// time.
pub(crate) fn queue(start: Start) -> io::Result<(Entrance, Arrivals)> {
    let (sender, receiver) = channel();
    let (reader, writer) = io::pipe()?;
    let place = match start {
        Start::Immediately => Place::Free,
        Start::WhenAttached => Place::Reserved,
    };
    let entrance = Entrance {
        place: Arc::new(SharedPlace {
            state: Mutex::new(place),
            freed: Condvar::new(),
        }),
        sender,
        announcements: writer,
    };
    let arrivals = Arrivals {
        receiver,
        announcements: reader,
    };
    Ok((entrance, arrivals))
}

impl Entrance {
    /// Passes on the client that starts the program.
    pub(crate) fn start_program(
        &self,
        connection: &File,
        terminal: Option<TerminalSize>,
    ) -> Result<(), ServiceError> {
        let mut place = self.place.lock();
        if *place != Place::Reserved {
            let message = "no program in the guest waits for a client";
            return Err(ServiceError::new(Reason::InvalidRequest, message));
        }
        *place = Place::Taken;
        drop(place);
        self.pass_on(connection, terminal)
    }

    /// Passes on a client for the running program.
    pub(crate) fn attach(
        &self,
        connection: &File,
        terminal: Option<TerminalSize>,
    ) -> Result<(), ServiceError> {
        let place = self.place.lock();
        let is_occupied = |place: &mut Place| *place != Place::Free;
        let waited = self
            .place
            .freed
            .wait_timeout_while(place, LEAVE_TIMEOUT, is_occupied);
        let (mut place, _) = waited.unwrap_or_else(PoisonError::into_inner);
        if *place != Place::Free {
            let message = "another client is attached to the program";
            return Err(ServiceError::new(Reason::Busy, message));
        }
        *place = Place::Taken;
        drop(place);
        self.pass_on(connection, terminal)
    }

    /// Passes a client on to the supervisor. The caller has taken the place.
    fn pass_on(
        &self,
        connection: &File,
        terminal: Option<TerminalSize>,
    ) -> Result<(), ServiceError> {
        // After an error, the drop of this value makes the place free again.
        let place = TakenPlace(Arc::clone(&self.place));
        let pass_on = || {
            let attachment = Attachment {
                connection: connection.try_clone()?,
                terminal,
                _place: place,
            };
            let sent = self.sender.send(attachment);
            sent.map_err(|_| io::Error::from(ErrorKind::BrokenPipe))?;
            (&self.announcements).write_all(&[0])
        };
        pass_on().map_err(|error| ServiceError::refused("attach to the program", &error))
    }
}

impl Arrivals {
    /// Waits for the next client.
    pub(crate) fn next(&self) -> io::Result<Attachment> {
        (&self.announcements).read_exact(&mut [0])?;
        let received = self.receiver.recv();
        received.map_err(|_| ErrorKind::BrokenPipe.into())
    }
}

impl AsFd for Arrivals {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.announcements.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason(result: Result<(), ServiceError>) -> Reason {
        match result {
            Err(ServiceError::Refused(refusal)) => refusal.reason,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_program_has_one_client_at_a_time() {
        let connection = File::open("/dev/null").unwrap();
        let (entrance, arrivals) = queue(Start::Immediately).unwrap();
        let started = entrance.start_program(&connection, None);
        assert_eq!(reason(started), Reason::InvalidRequest);
        entrance.attach(&connection, None).unwrap();
        let first = arrivals.next().unwrap();
        assert_eq!(
            reason(entrance.attach(&connection, None)),
            Reason::Busy,
            "the first client is still attached"
        );
        drop(first);
        entrance.attach(&connection, None).unwrap();
        arrivals.next().unwrap();
    }

    #[test]
    fn a_client_waits_until_the_previous_one_has_left() {
        let connection = File::open("/dev/null").unwrap();
        let (entrance, arrivals) = queue(Start::Immediately).unwrap();
        entrance.attach(&connection, None).unwrap();
        let first = arrivals.next().unwrap();
        std::thread::scope(|scope| {
            let next = scope.spawn(|| entrance.attach(&connection, None));
            drop(first);
            next.join().unwrap().unwrap();
        });
        arrivals.next().unwrap();
    }

    #[test]
    fn the_client_that_starts_the_program_is_the_first_one() {
        let connection = File::open("/dev/null").unwrap();
        let (entrance, arrivals) = queue(Start::WhenAttached).unwrap();
        assert_eq!(reason(entrance.attach(&connection, None)), Reason::Busy);
        entrance.start_program(&connection, None).unwrap();
        drop(arrivals.next().unwrap());
        let again = entrance.start_program(&connection, None);
        assert_eq!(reason(again), Reason::InvalidRequest);
        entrance.attach(&connection, None).unwrap();
    }
}
