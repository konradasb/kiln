//! File copies between host and guest.

use std::fs::File;
use std::path::Path;

use kiln_agent_protocol::{Ending, FromGuest, FromHost, ProtocolError, Reason};
use kiln_file_copy::{CopyError, Destination, Piece};

use crate::service::{ServiceError, reason_of};

/// The result of a successful copy.
const COPIED: Ending = Ending::Exited(0);

impl From<CopyError> for ServiceError {
    fn from(error: CopyError) -> Self {
        let reason = match &error {
            CopyError::Refused { source, .. } => reason_of(source),
            CopyError::ForeignLink { .. } => Reason::NotPermitted,
            CopyError::InvalidName(_)
            | CopyError::LinkAsCopy(_)
            | CopyError::NothingSent(_)
            | CopyError::StrayContent => Reason::InvalidRequest,
            _ => Reason::Failed,
        };
        Self::new(reason, error.to_string())
    }
}

/// Receives files from the host, and creates them at `path`.
pub(crate) fn receive(
    path: &str,
    name: &str,
    mut connection: &File,
) -> Result<Ending, ServiceError> {
    let mut destination = Destination::through_trusted_links(Path::new(path), name)?;
    loop {
        match FromHost::read(&mut connection)? {
            Some(FromHost::Entry(entry)) => destination.add(&entry)?,
            Some(FromHost::Input(content)) if content.is_empty() => {
                destination.finish()?;
                return Ok(COPIED);
            }
            Some(FromHost::Input(content)) => destination.write(&content)?,
            Some(_) => {
                let message = "unexpected message during a file copy";
                return Err(ServiceError::new(Reason::InvalidRequest, message));
            }
            None => {
                let early = std::io::ErrorKind::UnexpectedEof;
                return Err(ProtocolError::Interrupted(early.into()).into());
            }
        }
    }
}

/// Sends the file or directory at `path` to the host.
pub(crate) fn send(path: &str, mut connection: &File) -> Result<Ending, ServiceError> {
    kiln_file_copy::send(Path::new(path), |piece| {
        let message = match piece {
            Piece::Entry(entry) => FromGuest::Entry(entry),
            Piece::Content(content) => FromGuest::Output(content.to_vec()),
        };
        Ok::<_, ServiceError>(message.write(&mut connection)?)
    })?;
    Ok(COPIED)
}
