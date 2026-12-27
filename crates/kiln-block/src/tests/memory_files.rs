//! Disks on a tmpfs, whose requests the worker executes itself.

use std::os::fd::AsFd;

use super::*;
use crate::memory_files::is_in_memory;

/// Returns an image on a tmpfs.
fn image() -> Image {
    let image = Image::in_directory(Path::new("/dev/shm"));
    assert!(is_in_memory(File::open(&image.0).unwrap().as_fd()));
    image
}

#[test]
fn requests_of_all_sizes_reach_a_file_in_memory() {
    // The largest request covers the whole disk, and is written in several steps.
    for sectors in [1, 8, 128, 129, SECTOR_COUNT] {
        let image = image();
        let size = sectors * SECTOR;
        let first = SECTOR_COUNT - sectors;
        let bytes = u64::try_from(size).unwrap();
        let sector = u64::try_from(first).unwrap();
        let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
        let answer = ask(&mut guest, READ, sector, 0, bytes);
        assert_eq!(answer, (DONE, u32::try_from(size).unwrap() + 1));
        let mut expected = content();
        assert!(guest.read(DATA + 0x1000, size) == expected[first * SECTOR..]);

        let numbers = (0_u8..=250).cycle().take(size);
        let data: Vec<_> = numbers.collect();
        guest.write(DATA + 0x1000, &data);
        assert_eq!(ask(&mut guest, WRITE, sector, bytes, 0), (DONE, 1));
        assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
        expected[first * SECTOR..].copy_from_slice(&data);
        assert!(fs::read(&image.0).unwrap() == expected, "{sectors}");
    }
}

#[test]
fn concurrent_large_reads_reach_their_own_buffers() {
    // The worker and the kernel execute these reads at the same time.
    const COUNT: usize = 8;
    const SECTORS: usize = SECTOR_COUNT - COUNT;
    const SIZE: u64 = 0x1_f000;
    const DISTANCE: u64 = 0x4_0000;
    let image = image();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let requests = (DATA..).step_by(usize::try_from(DISTANCE).unwrap());
    let requests: Vec<_> = requests.zip(0_u8..).take(COUNT).collect();
    let expected = content();
    for _ in 0..20 {
        for (address, sector) in &requests {
            let header = [READ.to_le_bytes(), [0; 4], [*sector, 0, 0, 0], [0; 4]];
            guest.write(*address, &header.concat());
            guest.write(address + 0x1000, &vec![0xee; SECTORS * SECTOR]);
            let writable = [(address + 0x1000, SIZE), (address + 0xfff, 1)];
            guest.ask(0, &[(*address, 16)], &writable);
        }
        guest.answers(0, COUNT);
        for (address, sector) in &requests {
            assert_eq!(guest.read(address + 0xfff, 1), [DONE]);
            let start = usize::from(*sector) * SECTOR;
            let data = guest.read(address + 0x1000, SECTORS * SECTOR);
            assert!(
                data == expected[start..start + SECTORS * SECTOR],
                "{sector}"
            );
        }
    }
}

#[test]
fn a_truncated_file_in_memory_fails_reads() {
    let image = image();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let file = File::options().write(true).open(&image.0).unwrap();
    file.set_len(0).unwrap();
    assert_eq!(ask(&mut guest, READ, 0, 0, 512).0, FAILED);
}

#[test]
fn only_regular_files_on_a_tmpfs_are_in_memory() {
    // The node of a device is on a tmpfs, unlike its content.
    for path in ["/dev/null", "/proc/self/status"] {
        let file = File::open(path).unwrap();
        assert!(!is_in_memory(file.as_fd()), "{path}");
    }
}
