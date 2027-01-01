//! The files whose events wake up a task.

use std::borrow::Borrow;
use std::io;
use std::ops::Deref;
use std::os::fd::AsRawFd;
use std::sync::Arc;
#[cfg(any(test, feature = "stepped"))]
use std::sync::{Mutex, PoisonError};

use kiln_event::Event;

use crate::system::Poller;

/// The number of bits for the token in the data of a source.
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

    /// Returns the data that identifies a source of this task in a report. The 48 bits for the task
    /// suffice for one new task per microsecond for eight years.
    fn event_data(self, token: Token) -> u64 {
        self.0 << TOKEN_BITS | u64::from(token.0)
    }

    /// Returns the task and the token from the data of a report.
    pub(crate) fn from_event_data(data: u64) -> (Self, Token) {
        let [low, high, ..] = data.to_le_bytes();
        let token = Token(u16::from_le_bytes([low, high]));
        (Self(data >> TOKEN_BITS), token)
    }
}

/// What a file is watched for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Interest {
    /// New data in a file, or its end.
    Data,
    /// Room for new data in a file that was full.
    Room,
    /// Both.
    DataAndRoom,
}

/// The number of sources that a worker of a test still accepts, or `None` without a limit.
#[cfg(any(test, feature = "stepped"))]
#[derive(Clone, Debug, Default)]
pub(crate) struct SourceLimit(Arc<Mutex<Option<usize>>>);

#[cfg(any(test, feature = "stepped"))]
impl SourceLimit {
    /// Changes the number.
    pub(crate) fn set(&self, count: Option<usize>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = count;
    }

    /// Accepts a source, or fails with the error of Linux at the limit of a user.
    fn spend(&self) -> io::Result<()> {
        let mut count = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = count.as_mut() {
            let left = count.checked_sub(1);
            *count = left.ok_or(io::ErrorKind::StorageFull)?;
        }
        Ok(())
    }
}

/// The registration of a task's sources with its worker.
#[derive(Clone, Debug)]
pub struct Sources {
    /// The files that the worker watches.
    poller: Arc<Poller>,
    /// The task that the sources belong to.
    task: TaskId,
    /// The number of sources that the host still accepts.
    #[cfg(any(test, feature = "stepped"))]
    limit: SourceLimit,
}

impl Sources {
    /// Returns the registration for a task.
    pub(crate) fn new(poller: Arc<Poller>, task: TaskId) -> Self {
        Self {
            poller,
            task,
            #[cfg(any(test, feature = "stepped"))]
            limit: SourceLimit::default(),
        }
    }

    /// Returns the registration with this limit.
    #[cfg(any(test, feature = "stepped"))]
    pub(crate) fn with_limit(self, limit: SourceLimit) -> Self {
        Self { limit, ..self }
    }

    /// Wakes up the task for each signal of an event. The task never has to take the event, and
    /// nothing else may do so.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of files, or if the user's limit of epoll
    /// watches is reached.
    pub fn add_event<E: Borrow<Event> + AsRawFd>(
        &self,
        event: E,
        token: Token,
    ) -> io::Result<Source<E>> {
        #[cfg(any(test, feature = "stepped"))]
        self.limit.spend()?;
        let data = self.task.event_data(token);
        self.poller.add_event(event.borrow(), data)?;
        Ok(self.source(event, data))
    }

    /// Wakes up the task whenever new data arrives in a file.
    ///
    /// The source is edge-triggered: the task runs once for each arrival, even if it reads nothing.
    /// The file must therefore be read until a read would block.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be watched, as regular files on Linux, or if the user's limit of
    /// epoll watches is reached.
    pub fn add<File: AsRawFd>(&self, file: File, token: Token) -> io::Result<Source<File>> {
        self.watch(file, token, Interest::Data)
    }

    /// Wakes up the task whenever new data arrives in a file, or a full file accepts writes again.
    /// The source is edge-triggered, as in [`Sources::add`], so the task must read and write until
    /// the file would block.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Sources::add`].
    pub fn add_duplex<File: AsRawFd>(&self, file: File, token: Token) -> io::Result<Source<File>> {
        self.watch(file, token, Interest::DataAndRoom)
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
        self.watch(file, token, Interest::Room)
    }

    /// Registers a file.
    fn watch<File: AsRawFd>(
        &self,
        file: File,
        token: Token,
        interest: Interest,
    ) -> io::Result<Source<File>> {
        #[cfg(any(test, feature = "stepped"))]
        self.limit.spend()?;
        let data = self.task.event_data(token);
        self.poller.add(file.as_raw_fd(), interest, data)?;
        Ok(self.source(file, data))
    }

    /// Returns a registered source.
    fn source<File: AsRawFd>(&self, file: File, data: u64) -> Source<File> {
        Source {
            file,
            data,
            poller: Arc::clone(&self.poller),
        }
    }
}

/// A file whose events wake up a task until this value is dropped.
///
/// Dropping it removes the file from the worker explicitly. Closing the file would not be enough if
/// it has other descriptors, as the event of a queue notification does.
#[derive(Debug)]
pub struct Source<File: AsRawFd> {
    /// The file.
    file: File,
    /// The identification of the task and of the file in a report.
    data: u64,
    /// The files that the worker watches.
    poller: Arc<Poller>,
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
        let interest = if is_awaited {
            Interest::DataAndRoom
        } else {
            Interest::Data
        };
        let file = self.file.as_raw_fd();
        self.poller.change(file, interest, self.data)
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
        if let Err(error) = self.poller.remove(self.file.as_raw_fd(), self.data) {
            log::error!("a worker cannot stop watching a file: {error}");
        }
    }
}
