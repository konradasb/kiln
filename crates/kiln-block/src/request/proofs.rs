//! Proofs that each operation of the kernel is within the range of its request, and within the data
//! of its file. The kernel can end an operation early at any byte.

use std::mem::ManuallyDrop;

use kiln_overlay::{Overlay, Place, Run};

use super::location::Part;
use super::*;
use crate::disk::SECTOR_SIZE;

/// Returns a read or a write of any range of a disk with this number of sectors, of which any part
/// is complete.
fn any_request(sector_count: u64) -> ManuallyDrop<Request> {
    let range = DataRange {
        position: kani::any(),
        size: kani::any(),
    };
    // `an_accepted_range_is_on_the_disk` proves these facts about each range, and `Demand::new`
    // completes an empty one immediately.
    let end = range.position.checked_add(range.size.as_u64());
    kani::assume(end.is_some_and(|end| end <= sector_count * SECTOR_SIZE));
    kani::assume(range.position % SECTOR_SIZE == 0 && range.size.as_u64() % SECTOR_SIZE == 0);
    kani::assume(range.size > ByteSize::ZERO);
    ManuallyDrop::new(Request {
        chain: Chain::without_buffers(),
        action: if kani::any() {
            Action::Read(range)
        } else {
            Action::Write {
                range,
                is_durable: kani::any(),
            }
        },
        // A complete request is answered, and has no further part.
        done: kani::any_where(|done| *done < range.size),
        part: DataRange {
            position: 0,
            size: ByteSize::ZERO,
        }
        .in_file(DiskFile::Base),
        announced: None,
    })
}

/// Checks the effect of an operation of the kernel that transfers any part of the located data.
fn assert_progress(request: &mut Request) {
    let size = request.action.range().unwrap().size;
    let before = request.done;
    // The kernel transfers at most the requested size, which `IORING_OP_READV` and `preadv2`
    // guarantee.
    let count: u32 = kani::any_where(|count| u64::from(*count) <= request.part.size.as_u64());
    let advance = request.end_part(count);
    assert_eq!(request.done.as_u64(), before.as_u64() + u64::from(count));
    assert!(request.done <= size);
    assert_eq!(advance == Advance::Complete, request.done == size);
    assert_eq!(advance == Advance::Nothing, count == 0);
    kani::cover!(advance == Advance::Complete, "a complete request");
    kani::cover!(advance == Advance::Partial, "a partial transfer");
}

/// Without an overlay, each part is the rest of the request, at the same position in the file.
#[kani::proof]
fn a_part_of_a_raw_disk_is_the_rest_of_the_request() {
    // `an_accepted_range_is_on_the_disk` names the origin of this limit.
    let sector_count = kani::any_where(|count| *count <= u64::MAX / SECTOR_SIZE);
    let mut request = any_request(sector_count);
    let range = request.action.range().unwrap();
    let located = request.locate_part(None);

    assert!(matches!(located, Part::InFile));
    let FilePart {
        file,
        position,
        size,
    } = request.part;
    assert_eq!(file, DiskFile::Base);
    assert_eq!(position, range.position + request.done.as_u64());
    assert_eq!(
        position + size.as_u64(),
        range.position + range.size.as_u64()
    );
    assert_progress(&mut request);
}

/// Stands in for [`Overlay::run`]: the first sector is anywhere, together with any number of the
/// following ones.
fn any_run(overlay: &Overlay, sectors: Range<u64>) -> Run {
    let place = match kani::any() {
        0 => Place::Overlay,
        1 => Place::Base,
        _ => Place::BeyondBase,
    };
    let end = kani::any_where(|end| sectors.start < *end && *end <= sectors.end);
    // `Layers::run` ends a run in the base at the end of the base.
    kani::assume(place != Place::Base || end <= overlay.layers().sector_count());
    Run { place, end }
}

/// With an overlay, each part is within the data of the overlay or within the base, whatever
/// sectors the guest has written before. The overlay has no layers, whose data has the same layout
/// as that of the overlay.
#[kani::proof]
#[kani::unwind(2)]
#[kani::stub(Overlay::run, any_run)]
fn a_part_of_a_disk_with_an_overlay_is_in_its_file() {
    let overlay = ManuallyDrop::new(Overlay::with_any_layout());
    let mut request = any_request(overlay.size().sector_count());
    let range = request.action.range().unwrap();
    let start = range.position + request.done.as_u64();
    let left = range.size.as_u64() - request.done.as_u64();

    match request.locate_part(Some(&overlay)) {
        Part::InFile => {
            let part = request.part;
            let size = part.size.as_u64();
            assert!(0 < size && size <= left);
            let (first, end) = match part.file {
                DiskFile::Overlay => (overlay.data_start(), overlay.file_size()),
                DiskFile::Base => (0, overlay.layers().sector_count() * SECTOR_SIZE),
                _ => unreachable!(),
            };
            assert_eq!(part.position, first + start);
            assert!(part.position + size <= end);
            kani::cover!(part.file == DiskFile::Overlay && size < left, "a part");
            kani::cover!(part.position % SECTOR_SIZE != 0, "the rest of a sector");
            assert_progress(&mut request);
        }
        Part::Zeros(size) => {
            assert!(ByteSize::ZERO < size && size.as_u64() <= left);
            assert!(matches!(request.action, Action::Read(_)));
            kani::cover!(true, "zeros");
        }
        Part::Kept(_) => unreachable!(),
    }
}
