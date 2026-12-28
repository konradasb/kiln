//! Requests to migrate a VM and to receive one.

use std::collections::BTreeSet;
use std::fs::File;
use std::num::NonZeroU32;
use std::os::fd::OwnedFd;
use std::time::Duration;

use kiln_spec::SpecOverrides;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{PassedFile, PassedFiles, Problem};

/// The maximum pause of the guest without a value in the request.
const DEFAULT_MAX_PAUSE: Duration = Duration::from_millis(300);

/// A request to migrate a VM. The client connects to the destination first, with the request
/// `receiveVm`, and sends the open connection with this request.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MigrateVm {
    /// The connection to the destination: a stream socket.
    pub connection: PassedFile,
    /// The maximum pause of the guest for the transfer of the memory and the copied overlays that
    /// remain at the end, in milliseconds. Kiln estimates the pause from the speed of the transfer
    /// until then. If it would be longer, the migration fails and the guest continues to run. The
    /// default is 300.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pause_ms: Option<NonZeroU32>,
    /// The IDs of the disks whose persistent `overlay` is copied to the destination, which creates
    /// the file. The overlays of all other disks must be on storage that both hosts share. A
    /// `temporary_overlay` is always copied. This field is new in version 1.4 of the API. An
    /// earlier process refuses a request with this field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy_overlays: Vec<String>,
}

/// A request to receive a VM from another process.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiveVm {
    /// Changes of the host resources in the spec of the VM, such as the paths of its sockets.
    #[serde(default)]
    pub overrides: SpecOverrides,
}

/// The destination of a migration, as the source uses it.
#[derive(Debug)]
pub struct MigrationTarget {
    /// The connection to the destination.
    pub connection: File,
    /// The maximum pause of the guest for the remaining memory and overlays.
    pub max_pause: Duration,
    /// The IDs of the disks whose persistent overlays are copied.
    pub copy_overlays: BTreeSet<String>,
}

impl MigrateVm {
    /// Takes the connection from the files that arrived with the request.
    pub(crate) fn target(&self, passed: Vec<OwnedFd>) -> Result<MigrationTarget, Box<Problem>> {
        let connection = PassedFiles::new(passed).take(self.connection, "/connection/fd")?;
        let max_pause = self.max_pause_ms;
        Ok(MigrationTarget {
            connection: connection.into(),
            max_pause: max_pause.map_or(DEFAULT_MAX_PAUSE, |pause| {
                Duration::from_millis(pause.get().into())
            }),
            copy_overlays: self.copy_overlays.iter().cloned().collect(),
        })
    }
}
