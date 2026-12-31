//! Live migration.

use std::num::NonZeroU32;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use kiln_api::{MIGRATION_PROTOCOL, MigrateVm, PassedFile, ReceiveVm, Vm};
use kiln_spec::SpecOverrides;

use super::Client;
use super::requests::{path_of, read, to_json};
use crate::Error;

/// Options for a migration.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MigrationOptions {
    /// The host resources that differ at the destination, such as the path of the vsock socket.
    pub overrides: SpecOverrides,
    /// The maximum pause of the guest for the memory and the copied overlays that remain at the
    /// end. If Kiln expects a longer pause, the migration fails and the guest continues to run at
    /// the source. The default is 300 ms.
    pub max_pause: Option<Duration>,
    /// The IDs of the disks whose persistent `overlay` is copied. The destination creates the file,
    /// and needs only the image and the layers of the disk. Both hosts need a later version than
    /// Kiln 1.0.
    pub copy_overlays: Vec<String>,
}

impl Client {
    /// Migrates a VM to the process of another client, which must have no VM yet. The guest runs
    /// while its memory is copied, except for a short pause at the end. On success, the VM runs at
    /// the destination, and this process has a stopped VM with the reason
    /// [`Migrated`](kiln_api::StopReason::Migrated).
    ///
    /// The destination can be on another host, but the VM must be on this one. All disks must be on
    /// storage that both hosts share, except the contents of each `temporary_overlay` and of the
    /// overlays in `options`, which are copied. For a destination on another host, all data passes
    /// through this process, which must exist until the end.
    ///
    /// ```no_run
    /// use kiln_sdk::{Client, MigrationOptions};
    ///
    /// let source = Client::new("/run/web.sock");
    /// let destination = Client::new("/run/web2.sock");
    /// source.migrate("web", &destination, &MigrationOptions::default())?;
    /// source.delete("web")?;
    /// # Ok::<(), kiln_sdk::Error>(())
    /// ```
    ///
    /// A [cancellation](Self::with_cancellation) or a time limit ends the migration only before the
    /// source has released the VM. Afterwards, this method waits for the outcome, normally for some
    /// milliseconds and at most for 15 s, and can still succeed. Without a response, the error has
    /// the code [`MigrationOutcomeUnknown`](kiln_error_codes::ErrorCode::MigrationOutcomeUnknown).
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or cannot be migrated, if the destination has a VM or cannot
    /// run this one, or if the connection is interrupted. The guest then continues to run at the
    /// source, except after an error with the code
    /// [`MigrationOutcomeUnknown`](kiln_error_codes::ErrorCode::MigrationOutcomeUnknown) or after
    /// [`Error::Interrupted`]. The guest may then run at the destination.
    pub fn migrate(
        &self,
        name: &str,
        destination: &Self,
        options: &MigrationOptions,
    ) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        // This reports a wrong name before the destination waits for a VM.
        self.vm(name)?;
        let connection = destination.receive(&options.overrides)?;
        let max_pause = options.max_pause.map(|pause| {
            let milliseconds = u32::try_from(pause.as_millis()).unwrap_or(u32::MAX);
            NonZeroU32::new(milliseconds).unwrap_or(NonZeroU32::MIN)
        });
        let request = to_json(&MigrateVm {
            connection: PassedFile { fd: 0 },
            max_pause_ms: max_pause,
            copy_overlays: options.copy_overlays.clone(),
        })?;
        let path = format!("{}/migrations", path_of(name));
        read(
            &self
                .send_migration(&path, &request, connection.as_fd())?
                .body,
        )
    }

    /// Prepares the process of this client for the arrival of a VM. Returns the connection for it.
    fn receive(&self, overrides: &SpecOverrides) -> Result<UnixStream, Error> {
        let request = to_json(&ReceiveVm {
            overrides: overrides.clone(),
        })?;
        let connection = self.upgrade("POST", "/v1/migrations", MIGRATION_PROTOCOL, &request)?;
        connection.into_unix_stream().map_err(Error::of_connection)
    }
}
