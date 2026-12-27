//! The source and the loading strategy of the memory in a restore.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{SpecError, paths};

/// The default timeout for a memory server.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// How to load the memory of a snapshot.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SavedMemory {
    /// When the memory is read.
    pub load: MemoryLoad,
    /// Where the memory is read from.
    pub source: MemorySource,
    /// The absolute path of the Unix socket of the memory server, if `source` is `server`.
    /// `/dev/fd/N` is an open connection to the server that the client sends with the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
    /// How long the guest waits for a response of the memory server, in milliseconds, before the VM
    /// ends. The default is 60000.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<NonZeroU32>,
}

/// When the memory of a snapshot is read.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryLoad {
    /// Each page is read when the guest first accesses it, so the guest runs at once. The snapshot
    /// must not change while the VM exists.
    #[default]
    Lazy,
    /// All memory is read before the guest runs. The snapshot can then be removed.
    Eager,
}

/// Where the memory of a snapshot is read from.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemorySource {
    /// The file `memory` in the directories of the snapshot and its parents.
    #[default]
    File,
    /// A program that implements the memory server protocol. The snapshot directory then needs only
    /// the file `state`.
    Server,
}

/// The validated source of the memory of a snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryOrigin<'document> {
    /// The files of the snapshot and of its parents.
    Files,
    /// A memory server.
    Server {
        /// The path of its Unix socket.
        socket: &'document Path,
        /// The maximum time for a response.
        timeout: Duration,
    },
}

impl SavedMemory {
    /// Returns the source of the memory.
    ///
    /// # Errors
    ///
    /// Fails if a required field is missing, or if a field does not apply to the source.
    pub fn origin(&self) -> Result<MemoryOrigin<'_>, SpecError> {
        let timeout = self
            .timeout_ms
            .map(|time| Duration::from_millis(time.get().into()));
        match (self.source, &self.socket) {
            (MemorySource::Server, Some(socket)) => Ok(MemoryOrigin::Server {
                socket,
                timeout: timeout.unwrap_or(DEFAULT_TIMEOUT),
            }),
            (MemorySource::Server, None) => Err(SpecError::invalid(
                "a memory server requires the path of its socket",
            )
            .within_field("socket")),
            (MemorySource::File, None) if timeout.is_none() => Ok(MemoryOrigin::Files),
            (MemorySource::File, socket) => {
                let field = if socket.is_some() {
                    "socket"
                } else {
                    "timeout_ms"
                };
                let message = "this field requires the `source` \"server\"";
                Err(SpecError::invalid(message).within_field(field))
            }
        }
    }

    /// Checks that the path of the socket is absolute.
    ///
    /// # Errors
    ///
    /// Fails if the path is relative.
    pub fn require_absolute_paths(&self) -> Result<(), SpecError> {
        let mut socket = self.socket.clone();
        paths::require_absolute(paths::optional([("socket", &mut socket)]))
    }
}

/// The source is the files of the snapshot.
impl From<MemoryLoad> for SavedMemory {
    fn from(load: MemoryLoad) -> Self {
        Self {
            load,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{UnknownFields, read_json};

    fn read(document: &str) -> Result<SavedMemory, SpecError> {
        read_json(document.as_bytes(), UnknownFields::Refuse)
    }

    #[test]
    fn the_source_is_a_file_or_a_memory_server() {
        assert_eq!(read("{}").unwrap().origin(), Ok(MemoryOrigin::Files));
        let server = r#"{ "source": "server", "socket": "/m", "timeout_ms": 1500 }"#;
        let origin = MemoryOrigin::Server {
            socket: Path::new("/m"),
            timeout: Duration::from_millis(1500),
        };
        assert_eq!(read(server).unwrap().origin(), Ok(origin));
        for (document, pointer) in [
            (r#"{ "source": "server" }"#, "/socket"),
            (r#"{ "socket": "/m" }"#, "/socket"),
            (r#"{ "timeout_ms": 5 }"#, "/timeout_ms"),
        ] {
            let error = read(document).unwrap().origin().unwrap_err();
            assert_eq!(error.pointer(), pointer);
        }
        let zero = read(r#"{ "source": "server", "socket": "/m", "timeout_ms": 0 }"#);
        assert_eq!(zero.unwrap_err().pointer(), "/timeout_ms");
        let relative = read(r#"{ "source": "server", "socket": "m" }"#).unwrap();
        let error = relative.require_absolute_paths().unwrap_err();
        assert_eq!(error.pointer(), "/socket");
    }
}
