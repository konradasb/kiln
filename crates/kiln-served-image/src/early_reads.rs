//! Reads of an image before the thread of its connection runs.
//!
//! The file of a layer begins with a header and a map, which a disk needs before the guest runs.
//! There is no disk queue yet, so the calling thread waits for the pieces itself.

use std::ops::Range;
use std::time::Instant;

use kiln_disk_protocol::{Failure, KilnMessage, Part, ServerMessage};
use kiln_message_socket::MessageError;
use kiln_units::ByteSize;

use crate::connection::{Connection, next_message, report};
use crate::{ServedImage, ServerError, Shared, lock};

impl ServedImage {
    /// Waits until the file contains this range, given by its positions in bytes. Positions beyond
    /// the end of the image are ignored. The timeout of the image limits the whole wait.
    ///
    /// This method must precede [`Self::start`], and does not apply to the result of
    /// [`Self::share`]. It does not connect again if the server ends.
    ///
    /// # Errors
    ///
    /// Fails if a piece is missing and the server does not provide it within the timeout, or if
    /// this image has no connection of its own.
    pub fn fetch_before_start(&self, positions: &Range<u64>) -> Result<(), ServerError> {
        let numbers = self.shared.pieces.around(positions);
        if self.shared.ready.contains(&numbers) {
            return Ok(());
        }
        let mut connection = lock(&self.connection);
        let connection = connection.as_mut().ok_or(ServerError::NotGreeted)?;
        self.shared
            .fetch(&numbers, connection)
            .inspect_err(|error| report(connection, error))
    }
}

impl Shared {
    /// Requests the missing pieces, and waits for them.
    fn fetch(&self, numbers: &Range<u64>, connection: &mut Connection) -> Result<(), ServerError> {
        let started = Instant::now();
        let timeout = self.settings.timeout;
        // The server may already have reported some of these pieces.
        while let Some(message) = next_message(connection)? {
            self.note(message, numbers)?;
            if started.elapsed() >= timeout {
                break;
            }
        }
        let Some(missing) = self.ready.missing_in(numbers) else {
            return Ok(());
        };
        let part = self.pieces.part(&missing);
        connection.queue(KilnMessage::Want(part));
        connection.flush()?;
        while !self.ready.contains(&missing) {
            let rest = timeout.saturating_sub(started.elapsed());
            if rest.is_zero() {
                return Err(ServerError::Late {
                    position: part.position,
                    size: ByteSize::from_bytes(part.size),
                    timeout,
                });
            }
            let has_answer = connection.wait_within(rest);
            if has_answer.map_err(MessageError::Connection)?
                && let Some(message) = next_message(connection)?
            {
                self.note(message, &missing)?;
            }
        }
        Ok(())
    }

    /// Processes a message of the server. Fails if the server cannot provide one of the `wanted`
    /// pieces.
    fn note(&self, message: ServerMessage, wanted: &Range<u64>) -> Result<(), ServerError> {
        match message {
            ServerMessage::Ready(part) => {
                self.ready.insert(&self.numbers(part)?);
                Ok(())
            }
            ServerMessage::Unavailable {
                position,
                size,
                message,
            } => {
                let numbers = self.numbers(Part { position, size })?;
                if self.lacks_common_piece(&numbers, wanted) {
                    return Err(ServerError::failed(&message));
                }
                Ok(())
            }
            ServerMessage::Welcome { .. } => Err(ServerError::Rule("unexpected second `welcome`")),
            ServerMessage::Failed(Failure { message }) => Err(ServerError::failed(&message)),
        }
    }
}
