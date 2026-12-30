//! The wait for the events of a running command: messages, input, output and its exit.

use std::io;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

use super::{Peers, Role, Session};

/// The events of a connection that the host has closed.
pub(super) const GONE: PollFlags = PollFlags::RDHUP.union(PollFlags::HUP).union(PollFlags::ERR);

/// An event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Event {
    /// The host has sent a message.
    Message,
    /// The host has closed the connection.
    HostGone,
    /// The command can receive input.
    Input,
    /// Standard output is available.
    Output,
    /// Standard error is available.
    ErrorOutput,
    /// A client wants to attach to the command.
    Arrival,
    /// The input device with this index has events.
    Device(usize),
    /// The command has exited.
    Ended,
}

impl Session {
    /// Waits for events.
    pub(super) fn wait(&self, peers: Peers<'_>) -> io::Result<Vec<Event>> {
        // A closed connection is detected even while no messages are read.
        let mut awaited = PollFlags::RDHUP;
        if self.waiting.is_empty() {
            awaited |= PollFlags::IN;
        }
        let input = self.streams.input.as_ref();
        let input = input.filter(|_| !self.waiting.is_empty());
        let output = self.streams.output.as_ref();
        let error_output = self.streams.error_output.as_ref();
        let mut sources = Vec::new();
        let host = peers.host;
        sources.extend(host.map(|file| (Event::Message, PollFd::new(file, awaited))));
        let arrivals = peers.arrivals;
        sources.extend(arrivals.map(|file| {
            (
                Event::Arrival,
                PollFd::from_borrowed_fd(file, PollFlags::IN),
            )
        }));
        sources.extend(output.map(|file| (Event::Output, PollFd::new(file, PollFlags::IN))));
        sources.extend(
            error_output.map(|file| (Event::ErrorOutput, PollFd::new(file, PollFlags::IN))),
        );
        sources.extend(input.map(|file| (Event::Input, PollFd::new(file, PollFlags::OUT))));
        if let Role::Main { input_devices, .. } = &self.role {
            let devices = input_devices.iter().enumerate();
            sources.extend(
                devices.map(|(index, device)| {
                    (Event::Device(index), PollFd::new(device, PollFlags::IN))
                }),
            );
        }
        // The exit is the last event, so that earlier output is processed first.
        sources.push((Event::Ended, PollFd::new(&self.process, PollFlags::IN)));
        let (events, mut files): (Vec<_>, Vec<_>) = sources.into_iter().unzip();
        match poll(&mut files, None) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        let ready = events.into_iter().zip(files).filter_map(|(event, file)| {
            let what = file.revents();
            if event == Event::Message && what.intersects(GONE) {
                Some(Event::HostGone)
            } else {
                (!what.is_empty()).then_some(event)
            }
        });
        Ok(ready.collect())
    }
}
