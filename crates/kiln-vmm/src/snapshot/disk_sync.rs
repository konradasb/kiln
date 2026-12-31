//! Sync of the disks that a migration does not copy.
//!
//! The destination opens the same files as the source, so all writes of the guest must be durable
//! before. The host can have gigabytes of unwritten data, and the destination gives up after 10 s
//! without a message. The source therefore sends messages during the sync.

use std::iter;
use std::time::{Duration, Instant};

use kiln_memory::{GuestMemory, JointSync};
use kiln_migration::DepartingVm;
use kiln_snapshot::PAGE_SIZE;

use super::SnapshotError;
use super::job::OtherDisk;
use crate::migration::{MemorySender, MigrationConnection, ZeroPages};

/// The interval of the messages.
const MESSAGE_INTERVAL: Duration = Duration::from_secs(1);

/// Makes the data in these disks durable that the guest has written so far. The guest can run. The
/// source must not have sent the state yet, because the destination then accepts no more pages.
/// Returns early if `is_wanted` returns false.
pub(super) fn sync_other_disks<'disk>(
    vm: &mut DepartingVm<MigrationConnection, MigrationConnection>,
    memory: &GuestMemory,
    disks: impl IntoIterator<Item = &'disk OtherDisk>,
    joint_sync: &mut JointSync,
    is_wanted: impl Fn() -> bool,
) -> Result<(), SnapshotError> {
    let mut last_message = Instant::now();
    let mut sent = Ok(());
    for disk in disks {
        let written = disk.writer.write_ahead(joint_sync, || {
            if sent.is_ok() && last_message.elapsed() >= MESSAGE_INTERVAL {
                sent = repeat_first_page(vm, memory);
                last_message = Instant::now();
            }
            sent.is_ok() && is_wanted()
        });
        written.map_err(|source| disk.not_written(source))?;
        if sent.is_err() || !is_wanted() {
            break;
        }
    }
    sent
}

/// Sends the first page again, only to show the destination that this host still exists.
fn repeat_first_page(
    vm: &mut DepartingVm<MigrationConnection, MigrationConnection>,
    memory: &GuestMemory,
) -> Result<(), SnapshotError> {
    let first = iter::once(0..PAGE_SIZE).collect();
    MemorySender::send(vm, memory, first, ZeroPages::Named, |_| true).map(drop)
}
