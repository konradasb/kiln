//! The transfer of the state of the back end.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use zerocopy::IntoBytes;

use super::{Controls, Service};
use crate::message::{Direction, StateTransfer};

/// The result of a successful request without a file.
const NO_FILE: u64 = 1 << 8;

/// A fault in the transfer of the state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StateFault {
    /// The back end rejects the start of the transfer.
    Rejected,
    /// The back end replies with a file of its own.
    OwnFile,
    /// The back end replies to the start of the transfer only after the end of the fault.
    Silent,
    /// The back end neither completes nor ends the transfer.
    Stalled,
    /// The back end reports an error after the transfer.
    Failed,
}

/// The transfer of the state.
pub(super) struct StateTransfers<'a> {
    /// The controls.
    controls: &'a Controls,
    /// The transfer that has begun, with its file.
    begun: Option<(Direction, File)>,
}

impl<'a> StateTransfers<'a> {
    /// Returns a value without a transfer.
    pub(super) fn new(controls: &'a Controls) -> Self {
        Self {
            controls,
            begun: None,
        }
    }

    /// Begins a transfer. Returns the result, with a file if the back end uses its own.
    pub(super) fn begin(&mut self, payload: &[u8], file: OwnedFd) -> (u64, Option<OwnedFd>) {
        let mut directions = [Direction::Save, Direction::Load].into_iter();
        let direction =
            directions.find(|&direction| StateTransfer::new(direction).as_bytes() == payload);
        match self.fault() {
            Some(StateFault::Rejected) => (1 | NO_FILE, None),
            Some(StateFault::OwnFile) => (0, Some(file)),
            fault => {
                if fault == Some(StateFault::Silent) {
                    self.wait_for_end_of_fault();
                }
                self.begun = Some((direction.unwrap(), File::from(file)));
                (NO_FILE, None)
            }
        }
    }

    /// Completes a transfer that has begun. The front end must already know the result of
    /// [`Self::begin`].
    pub(super) fn go_on(&mut self) {
        if self.fault() == Some(StateFault::Stalled) {
            return;
        }
        let Some((direction, mut file)) = self.begun.take() else {
            return;
        };
        let Service::Console(text) = &self.controls.service else {
            return;
        };
        let mut text = text.lock().unwrap();
        match direction {
            // The front end closes the file if the state is too large.
            Direction::Save => drop(file.write_all(&text)),
            Direction::Load => {
                text.clear();
                file.read_to_end(&mut text).unwrap();
            }
        }
    }

    /// Returns the result of the last transfer.
    pub(super) fn result(&self) -> u64 {
        u64::from(self.fault() == Some(StateFault::Failed))
    }

    /// Waits until the test ends the fault or the back end.
    fn wait_for_end_of_fault(&self) {
        while self.fault().is_some() && !self.controls.has_ended.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Returns the fault to cause.
    fn fault(&self) -> Option<StateFault> {
        *self.controls.state_fault.lock().unwrap()
    }
}
