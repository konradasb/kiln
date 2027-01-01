//! Tests of the slots of a ring. The kernel receives no request.

use kiln_image::{Image, ImageAccess};
use kiln_memory::{Backing, RamRange};
use kiln_test_files::TestDirectory;
use kiln_units::GuestAddress;

use super::*;
use crate::{Disk, IoMethod, RingSupply};

/// A sync that keeps an object alive.
struct Sync {
    may_outlive_session: bool,
    alive: Arc<()>,
}

impl Submission for Sync {
    fn operation(&self) -> Result<Operation<'_>, QueueError> {
        Ok(Operation::Flush {
            file: DiskFile::Base,
        })
    }

    fn may_outlive_session(&self) -> bool {
        self.may_outlive_session
    }
}

/// Returns a request without a user.
fn sync(may_outlive_session: bool) -> Sync {
    Sync {
        may_outlive_session,
        alive: Arc::default(),
    }
}

fn memory() -> GuestMemory {
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_mib(1),
    };
    GuestMemory::new(&[ram], Backing::Memfd).unwrap()
}

/// Returns a ring for a session after one that has left the sync in this slot in flight.
fn ring_after(earlier_sync: Option<usize>) -> Ring<Sync> {
    let directory = TestDirectory::new("ring");
    let path = directory.join("image");
    std::fs::write(&path, [0; 512]).unwrap();
    let image = Image::open(&path, ImageAccess::ReadWrite).unwrap();
    let disk = Disk::from_image(image, "disk0").unwrap();
    let rings = Arc::new(RingSupply::until_confinement());
    let storage = Storage::new(disk, IoMethod::Synchronous, rings, 1).unwrap();
    let spare = storage.spare_queues.take().unwrap();
    storage.spare_queues.put_back(SpareRing {
        earlier_sync,
        ..spare
    });
    Ring::new(Arc::new(storage), &memory(), sync(true), None).unwrap()
}

/// Puts a request into a slot, as if the kernel had received it.
fn begin(ring: &mut Ring<Sync>, request: Sync) -> usize {
    let index = ring.requests.free.pop().unwrap();
    ring.requests.slots[index].request = Some(request);
    index
}

#[test]
fn a_sync_outlives_a_session_only_without_other_requests() {
    let mut ring = ring_after(Some(2));
    assert!(!ring.is_idle());
    assert_eq!((ring.outliving(), ring.can_rest()), (Some(2), true));
    // No other request uses the slot, because the result contains its index.
    assert!(!ring.requests.free.contains(&2));
    let other = begin(&mut ring, sync(false));
    assert_eq!((ring.outliving(), ring.can_rest()), (None, false));
    ring.requests.slots[other].request = None;
    ring.requests.free.push(other);
    assert_eq!(ring.outliving(), Some(2));

    assert_eq!(ring.into_spare().earlier_sync, Some(2));
}

/// The next session would wait for its result forever.
#[test]
fn a_sync_that_the_worker_has_not_begun_does_not_outlive_a_session() {
    let mut ring = ring_after(None);
    assert!(ring.push(sync(true)).unwrap().is_ok());
    assert_eq!((ring.outliving(), ring.can_rest()), (None, false));
    assert!(ring.take_completed().is_some());
    assert!(ring.is_idle() && ring.can_rest());
}

#[test]
fn a_request_with_memory_does_not_outlive_a_session() {
    let mut ring = ring_after(None);
    assert!(ring.is_idle() && ring.can_rest());
    assert_eq!(ring.outliving(), None);
    begin(&mut ring, sync(false));
    assert_eq!((ring.outliving(), ring.can_rest()), (None, false));
}

/// The kernel would otherwise write to memory with another use.
#[test]
fn memory_of_requests_in_flight_is_never_freed() {
    for (free, is_kept) in [(vec![], true), (vec![1], true), (vec![0, 1], false)] {
        let request = sync(false);
        let alive = Arc::clone(&request.alive);
        let slot = |request| Slot {
            request,
            buffers: IoBuffers::new(memory()),
            page: None,
            is_read: false,
            is_shared: false,
            bounce: None,
            claim: None,
        };
        drop(Requests {
            slots: vec![slot(Some(request)), slot(None)],
            free,
        });
        assert_eq!(Arc::strong_count(&alive) > 1, is_kept);
    }
}
