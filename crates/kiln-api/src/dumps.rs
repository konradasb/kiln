//! Requests to write a crash dump.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use kiln_error_codes::ErrorCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::http::Response;
use crate::routes::SnapshotResponse;
use crate::snapshots::connection_of;
use crate::{PassedFile, PassedFiles, Problem};

/// The media type of a crash dump.
pub(crate) const DUMP_CONTENT_TYPE: &str = "application/x-coredump";

/// A request to write a crash dump: an ELF core file with the memory of the guest and the registers
/// of its vCPUs, for debuggers such as `crash` and `drgn`.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [{ "required": ["file"] }, { "required": ["stream"] }]))]
pub struct CreateDump {
    /// An empty regular file for the dump. The guest runs while most of its memory is copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PassedFile>,
    /// Writes the dump sequentially. The VM is paused until all of it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamedDump>,
}

/// A crash dump that is written to a pipe or a socket, or sent as the response.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StreamedDump {
    /// The position of the open file among those sent with the request. The first is 0. It is a
    /// pipe, a stream socket or a regular file. Without this, the response is the dump, which also
    /// works over a network. An interrupted dump is shorter than the segments in its header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fd: Option<usize>,
}

/// A completed crash dump.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct Dump {
    /// The release of the guest's Linux kernel, such as `6.12.63`. Without this, the memory has no
    /// description of a Linux kernel (`VMCOREINFO`), and debuggers may not recognise the dump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<String>,
}

/// The destination of a crash dump.
#[derive(Debug)]
pub enum DumpTarget {
    /// An empty regular file.
    File(File),
    /// A pipe or a socket.
    Stream {
        /// The open file.
        output: File,
        /// The bytes to write before the dump.
        preamble: Vec<u8>,
    },
}

impl CreateDump {
    /// Returns the kind of the response.
    pub(crate) fn response(&self) -> SnapshotResponse {
        match self.stream {
            Some(StreamedDump { fd: None }) => SnapshotResponse::Stream,
            _ => SnapshotResponse::Description,
        }
    }

    /// Takes the file from those that arrived with the request.
    pub(crate) fn target(
        &self,
        client: &UnixStream,
        passed: Vec<OwnedFd>,
    ) -> Result<DumpTarget, Box<Problem>> {
        let mut passed = PassedFiles::new(passed);
        match (self.file, self.stream) {
            (Some(file), None) => Ok(DumpTarget::File(passed.take(file, "/file/fd")?.into())),
            (None, Some(StreamedDump { fd: Some(fd) })) => Ok(DumpTarget::Stream {
                output: passed.take(PassedFile { fd }, "/stream/fd")?.into(),
                preamble: Vec::new(),
            }),
            (None, Some(StreamedDump { fd: None })) => Ok(DumpTarget::Stream {
                output: connection_of(client)?.into(),
                preamble: Response::beginning_of(DUMP_CONTENT_TYPE),
            }),
            _ => {
                let detail = "a crash dump needs either a `file` or a `stream`";
                Err(Box::new(Problem::new(ErrorCode::InvalidValue, detail)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_dump_has_either_a_file_or_a_stream() {
        let (client, _server) = UnixStream::pair().unwrap();
        let target = |request| {
            let request: CreateDump = serde_json::from_value(request).unwrap();
            request.target(&client, vec![File::open("/dev/null").unwrap().into()])
        };
        let of_file = target(json!({ "file": { "fd": 0 } })).unwrap();
        assert!(matches!(of_file, DumpTarget::File(_)));
        let DumpTarget::Stream { preamble, .. } = target(json!({ "stream": {} })).unwrap() else {
            unreachable!("the request has a stream")
        };
        assert!(preamble.starts_with(b"HTTP/1.1 200"));
        for request in [
            json!({}),
            json!({ "file": { "fd": 0 }, "stream": {} }),
            json!({ "file": { "fd": 1 } }),
            json!({ "stream": { "fd": 1 } }),
        ] {
            assert!(target(request).is_err());
        }
    }
}
