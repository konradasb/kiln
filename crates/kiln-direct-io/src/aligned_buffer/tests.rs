use proptest::prelude::*;

use super::*;

/// Returns a function that reads from `content` like direct I/O: it refuses unaligned requests, and
/// returns at most `limit` bytes at once.
fn reader(
    content: &[u8],
    limit: usize,
) -> impl FnMut(&mut [u8], u64) -> io::Result<usize> + use<'_> {
    move |bytes, position| {
        let start = usize::try_from(position).unwrap();
        let is_aligned = [start, bytes.len(), bytes.as_ptr().addr()]
            .into_iter()
            .all(|value| value.is_multiple_of(PAGE_SIZE));
        if !is_aligned {
            return Err(ErrorKind::InvalidInput.into());
        }
        let rest = content.get(start..).unwrap_or_default();
        let count = rest.len().min(bytes.len()).min(limit);
        bytes[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }
}

/// Returns bytes that differ between neighbouring positions and pages.
fn content(size: usize) -> Vec<u8> {
    (0..251).cycle().take(size).collect()
}

proptest! {
    #[test]
    fn any_range_can_be_read(
        file_size in 0_usize..40_000,
        start in 0_usize..40_000,
        size in 0_usize..40_000,
        limit in PAGE_SIZE..20_000,
    ) {
        let content = content(file_size);
        let mut bytes = vec![0; size];
        let position = u64::try_from(start).unwrap();
        let result = read_exact_with(&mut bytes, position, reader(&content, limit));
        match content.get(start..start + size) {
            Some(expected) => {
                prop_assert!(result.is_ok());
                prop_assert_eq!(bytes, expected);
            }
            None if size == 0 => prop_assert!(result.is_ok()),
            None => prop_assert_eq!(result.unwrap_err().kind(), ErrorKind::UnexpectedEof),
        }
    }
}

#[test]
fn reads_larger_than_the_buffer_are_complete() {
    let content = content(PAGES_AT_ONCE * PAGE_SIZE * 2 + 700);
    let mut bytes = vec![0; content.len() - 100];
    read_exact_with(&mut bytes, 100, reader(&content, usize::MAX)).unwrap();
    assert!(bytes == content[100..]);
}

#[test]
fn errors_end_a_read_unless_it_was_interrupted() {
    let mut errors = vec![ErrorKind::Other, ErrorKind::Interrupted];
    let error = read_exact_with(&mut [0; 10], 0, |_, _| Err(errors.pop().unwrap().into()));
    assert_eq!(error.unwrap_err().kind(), ErrorKind::Other);
}

#[test]
fn a_file_is_read_and_written() {
    let path = std::env::temp_dir().join(format!("kiln-aligned-buffer-{}", std::process::id()));
    let mut options = File::options();
    let options = options.read(true).write(true).create(true).truncate(true);
    let file = options.open(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let written = content(2 * PAGE_SIZE);
    write_all_at(&file, &written, 4096).unwrap();
    let mut read = vec![0; 5000];
    read_exact_at(&file, &mut read, 4100).unwrap();
    assert_eq!(read, written[4..5004]);
    let mut buffer = AlignedBuffer::with_room_for(5000);
    assert_eq!(
        buffer.read(&file, 7000, 5000).unwrap(),
        &written[2904..7904]
    );
    let error = buffer.read(&file, 7000, 5 * PAGE_SIZE).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    for (size, position) in [(PAGE_SIZE, 512), (512, 4096)] {
        let error = write_all_at(&file, &written[..size], position).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
}
