//! Live migration between two processes of a VMM.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::panic::resume_unwind;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use super::{ControlError, ControlledVmm, KILN_VM, remove_if_present};
use crate::vmm::Vmm;

/// The time limit until Cloud Hypervisor listens for a migration.
const LISTEN_TIMEOUT: Duration = Duration::from_secs(5);

/// The time between two checks of this condition.
const LISTEN_INTERVAL: Duration = Duration::from_micros(50);

impl ControlledVmm<'_> {
    /// Allows a second VMM to use the vsock socket of this guest. The connections of the guest
    /// remain, but the host cannot open new ones.
    pub(crate) fn release_vsock_socket(&self) -> Result<(), ControlError> {
        remove_if_present(&self.guest.socket).map_err(|source| ControlError::Guest {
            vmm: self.vmm,
            source,
        })
    }

    /// Migrates the running guest to `destination`, a VMM of the same type without a guest. Returns
    /// when the guest runs there.
    ///
    /// All data crosses a Unix socket. Cloud Hypervisor creates it at the path `socket`. The client
    /// of Kiln connects the two processes itself.
    pub(crate) fn migrate(
        &self,
        destination: &ControlledVmm<'_>,
        socket: &Path,
    ) -> Result<(), ControlError> {
        match self.vmm {
            Vmm::Kiln => self.migrate_in_kiln(destination),
            Vmm::CloudHypervisor => self.migrate_in_cloud_hypervisor(destination, socket),
            Vmm::Firecracker => Err(ControlError::NoMigration),
        }
    }

    /// Migrates the guest of Kiln. The response of the source follows the start at the destination.
    fn migrate_in_kiln(&self, destination: &ControlledVmm<'_>) -> Result<(), ControlError> {
        let failed = |source| ControlError::Api {
            vmm: self.vmm,
            source,
        };
        let body = json!({});
        let connection = destination
            .api
            .upgrade("/v1/migrations", "kiln-migration", &body);
        let connection = File::from(OwnedFd::from(connection.map_err(failed)?));
        let path = format!("/v1/vms/{KILN_VM}/migrations");
        let body = json!({ "connection": { "fd": 0 } });
        let answer = self
            .api
            .request_with_files("POST", &path, &body, &[connection]);
        answer.map(drop).map_err(failed)
    }

    /// Migrates the guest of Cloud Hypervisor. The response of the destination follows the start of
    /// the guest. The response of the source comes immediately.
    fn migrate_in_cloud_hypervisor(
        &self,
        destination: &ControlledVmm<'_>,
        socket: &Path,
    ) -> Result<(), ControlError> {
        let url = format!("unix:{}", socket.display());
        thread::scope(|scope| {
            let receive = json!({ "receiver_url": url });
            let received =
                scope.spawn(move || destination.put("/api/v1/vm.receive-migration", &receive));
            let deadline = Instant::now() + LISTEN_TIMEOUT;
            while !socket.exists() && !received.is_finished() && Instant::now() < deadline {
                thread::sleep(LISTEN_INTERVAL);
            }
            let target = json!({ "destination_url": url });
            let sent = self.put("/api/v1/vm.send-migration", &target);
            let received = received.join().unwrap_or_else(|panic| resume_unwind(panic));
            sent.and(received)
        })
    }
}
