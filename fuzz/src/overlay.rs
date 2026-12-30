//! The overlay of a disk, from an untrusted file.

use std::fs::File;
use std::os::unix::fs::FileExt;

use arbitrary::Arbitrary;
use kiln_overlay::{Layers, Overlay, Place, Run, SECTOR_SIZE, WhenNew};
use kiln_test_files::TestDirectory;

/// The maximum number of sectors of the base: slightly more than two pages of the map.
const MAX_SECTORS: u32 = 2 * 32768 + 100;

/// The maximum length of the file, which is beyond the start of the data.
const MAX_SIZE: u32 = 320 << 20;

/// A file, and its disk.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// The number of sectors of the base, which can exceed the maximum slightly.
    sector_count: u32,
    /// The number of additional sectors of a new disk.
    additional_count: u16,
    /// Whether the file is initially a valid overlay.
    is_overlay: bool,
    /// The writes of the guest.
    written: Vec<(u32, u16)>,
    /// Whether the VM was forked after the writes.
    is_frozen: bool,
    /// The new length of the file, if it changes.
    size: Option<u32>,
    /// The modifications of the file, with their positions.
    changes: Vec<(u16, &'data [u8])>,
    /// The size of the disk after a growth, in sectors.
    grown_count: Option<u64>,
}

/// Opens an arbitrary file as an overlay, and as a layer below another overlay. A refused file does
/// not change. In an accepted file, each sector of the disk has one location within the file, and
/// the locations are the same after the file is opened again, and after the disk has grown.
pub fn overlay(data: &[u8]) {
    let Ok(input) = Input::arbitrary(&mut arbitrary::Unstructured::new(data)) else {
        return;
    };
    let directory = TestDirectory::new("fuzz");
    let path = directory.join("overlay");
    let mut options = File::options();
    let options = options.read(true).write(true).create_new(true);
    let file = options.open(&path).unwrap();
    let base_count = u64::from(input.sector_count % MAX_SECTORS);
    let new_count = base_count + u64::from(input.additional_count);
    if input.is_overlay {
        fill(&file, base_count, new_count, &input);
    }
    if let Some(size) = input.size {
        file.set_len((size % MAX_SIZE).into()).unwrap();
    }
    for (position, bytes) in &input.changes {
        file.write_all_at(bytes, (*position).into()).unwrap();
    }

    let size_and_head = || {
        let mut head = vec![0; 1 << 17];
        let count = file.read_at(&mut head, 0).unwrap();
        head.truncate(count);
        (file.metadata().unwrap().len(), head)
    };
    let before = size_and_head();
    if let Ok(layers) = Layers::open([&file], base_count) {
        let mut options = File::options();
        let options = options.read(true).write(true).create_new(true);
        let top = options.open(directory.join("top")).unwrap();
        // The layer can have the maximum size of a file, which leaves no space for a map.
        if let Ok(overlay) = Overlay::open(&top, new_count, layers, WhenNew::Create) {
            check(&overlay, base_count, before.0);
        }
        assert_eq!(size_and_head(), before);
    }
    let open = |when_new| Overlay::open(&file, new_count, Layers::none(base_count), when_new);
    let Ok(overlay) = open(WhenNew::Create) else {
        assert_eq!(size_and_head(), before);
        return;
    };
    let size = file.metadata().unwrap().len();
    let runs = check(&overlay, base_count, size);
    let again = open(WhenNew::Refuse).unwrap();
    assert_eq!(check(&again, base_count, size), runs);
    if let Some(grown_count) = input.grown_count {
        let old_count = overlay.size().sector_count();
        let is_grown = overlay.size().grow(grown_count, &file).is_ok();
        let count = if is_grown { grown_count } else { old_count };
        assert!(count >= old_count);
        assert_eq!(overlay.size().sector_count(), count);
        let again = open(WhenNew::Refuse).unwrap();
        let grown = check(&again, base_count, size);
        let is_known = |run: &&Run| run.end < old_count;
        assert!(
            grown
                .iter()
                .zip(runs.iter().take_while(is_known))
                .all(|(run, old)| run == old)
        );
        assert_eq!(grown.last().map_or(0, |run| run.end), count);
    }
}

/// Creates an overlay with the writes of the guest.
fn fill(file: &File, base_count: u64, new_count: u64, input: &Input<'_>) {
    let layers = Layers::none(base_count);
    let mut overlay = Overlay::open(file, new_count, layers, WhenNew::Create).unwrap();
    for (start, count) in &input.written {
        let start = u64::from(start % (2 * MAX_SECTORS));
        overlay.insert(start..start + u64::from(*count));
    }
    if input.is_frozen {
        overlay.begin_freeze(file).unwrap();
        overlay.finish_freeze(file).unwrap();
    } else {
        overlay.commit(file).unwrap();
    }
}

/// Returns the locations of all sectors. Each must be in the base, in no file, or in a file of this
/// size.
fn check(overlay: &Overlay, base_count: u64, size: u64) -> Vec<Run> {
    let sector_count = overlay.size().sector_count();
    let mut runs = Vec::new();
    let mut next = 0;
    while next < sector_count {
        let run = overlay.run(next..sector_count);
        assert!(run.end > next && run.end <= sector_count);
        let last = overlay.data_position(run.place, run.end - 1);
        match run.place {
            Place::Base => assert!(run.end <= base_count),
            Place::BeyondBase => assert!(next >= base_count && last.is_none()),
            Place::Layer(_) | Place::Overlay => assert!(last.unwrap() + SECTOR_SIZE <= size),
        }
        next = run.end;
        runs.push(run);
    }
    runs
}
