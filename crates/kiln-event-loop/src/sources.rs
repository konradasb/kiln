//! The files whose events wake up a task.

use std::io;
use std::ops::Deref;
use std::os::fd::AsRawFd;
use std::sync::Arc;

use vmm_sys_util::epoll::{ControlOperation, Epoll, EpollEvent, EventSet};

/// The number of bits for the token in the data of an epoll event.
const TOKEN_BITS: u32 = 16;

/// The identifier of a source within its task, which assigns it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Token(pub u16);

/// The identifier of a task, which its worker never reuses.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct TaskId(pub(crate) u64);

impl TaskId {
    /// The worker itself, whose only source is the event for commands.
    pub(crate) const WORKER: Self = Self(0);

    /// Returns the data of the epoll events for a source of this task. The 48 bits for the task
    /// suffice for one new task per microsecond for eight years.
    fn event_data(self, token: Token) -> u64 {
        self.0 << TOKEN_BITS | u64::from(token.0)
    }

    /// Returns the task and the token from the data of an epoll event.
    pub(crate) fn from_event_data(data: u64) -> (Self, Token) {
        let [low, high, ..] = data.to_le_bytes();
        let token = Token(u16::from_le_bytes([low, high]));
        (Self(data >> TOKEN_BITS), token)
    }
}

/// The registration of a task's sources with the epoll instance of its worker.
#[derive(Clone, Debug)]
pub struct Sources {
    /// The epoll instance of the worker.
    epoll: Arc<Epoll>,
    /// The task that the sources belong to.
    task: TaskId,
}

impl Sources {
    /// Returns the registration for a task.
    pub(crate) fn new(epoll: Arc<Epoll>, task: TaskId) -> Self {
        Self { epoll, task }
    }

    /// Wakes up the task whenever new data arrives in a file.
    ///
    /// The source is edge-triggered: the task runs once for each arrival, even if it reads nothing.
    /// An eventfd therefore never has to be read. Any other file must be read until a read would
    /// block.
    ///
    /// # Errors
    ///
    /// Fails if the file does not support epoll, or if the user's limit of epoll watches is
    /// reached.
    pub fn add<File: AsRawFd>(&self, file: File, token: Token) -> io::Result<Source<File>> {
        self.add_events(file, token, EventSet::IN)
    }

    /// Wakes up the task whenever new data arrives in a file, or a full file accepts writes again.
    /// The source is edge-triggered, as in [`Sources::add`], so the task must read and write until
    /// the file would block.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Sources::add`].
    pub fn add_duplex<File: AsRawFd>(&self, file: File, token: Token) -> io::Result<Source<File>> {
        self.add_events(file, token, EventSet::IN | EventSet::OUT)
    }

    /// Wakes up the task whenever a full file accepts writes again. The source is edge-triggered,
    /// as in [`Sources::add`], so the task must write until the file would block.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Sources::add`].
    pub fn add_writable<File: AsRawFd>(
        &self,
        file: File,
        token: Token,
    ) -> io::Result<Source<File>> {
        self.add_events(file, token, EventSet::OUT)
    }

    /// Registers a file for these events.
    fn add_events<File: AsRawFd>(
        &self,
        file: File,
        token: Token,
        events: EventSet,
    ) -> io::Result<Source<File>> {
        let data = self.task.event_data(token);
        let event = EpollEvent::new(events | EventSet::EDGE_TRIGGERED, data);
        let operation = ControlOperation::Add;
        self.epoll.ctl(operation, file.as_raw_fd(), event)?;
        Ok(Source {
            file,
            data,
            epoll: Arc::clone(&self.epoll),
        })
    }
}

/// A file whose events wake up a task until this value is dropped.
///
/// Dropping it removes the file from the epoll instance explicitly. Closing the file would not be
/// enough if it has other descriptors, as the eventfd of a queue notification does.
#[derive(Debug)]
pub struct Source<File: AsRawFd> {
    /// The file.
    file: File,
    /// The identification of the task and of the file in the events.
    data: u64,
    /// The epoll instance of the worker.
    epoll: Arc<Epoll>,
}

impl<File: AsRawFd> Source<File> {
    /// Selects whether the task also wakes up when the file accepts writes again, for a file of
    /// [`Sources::add`]. If the file already accepts writes, the task wakes up immediately.
    ///
    /// A socket reports this event each time that the peer has received data. The task should
    /// therefore request it only while the socket is full.
    ///
    /// # Errors
    ///
    /// Fails if the kernel has no memory.
    pub fn await_room(&self, is_awaited: bool) -> io::Result<()> {
        let mut events = EventSet::IN | EventSet::EDGE_TRIGGERED;
        events.set(EventSet::OUT, is_awaited);
        let event = EpollEvent::new(events, self.data);
        self.epoll
            .ctl(ControlOperation::Modify, self.file.as_raw_fd(), event)
    }
}

impl<File: AsRawFd> Deref for Source<File> {
    type Target = File;

    fn deref(&self) -> &File {
        &self.file
    }
}

impl<File: AsRawFd> Drop for Source<File> {
    fn drop(&mut self) {
        let operation = ControlOperation::Delete;
        let descriptor = self.file.as_raw_fd();
        let result = self.epoll.ctl(operation, descriptor, EpollEvent::default());
        if let Err(error) = result {
            log::error!("cannot remove a file from epoll: {error}");
        }
    }
}
