//! Tests of complete files, which they read as a debugger does.

use proptest::prelude::*;

use super::*;

/// Returns the number of `SIZE` bytes at this position.
fn number<const SIZE: usize>(file: &[u8], position: u64) -> u64 {
    let position = usize::try_from(position).unwrap();
    let mut bytes = [0; 8];
    bytes[..SIZE].copy_from_slice(&file[position..position + SIZE]);
    u64::from_le_bytes(bytes)
}

/// The description of a kernel.
const DESCRIPTION: &[u8] = b"OSRELEASE=6.18.53\nPAGESIZE=4096\n";

/// Returns a page with this name and this description of a kernel.
fn page(name: &[u8], description: &[u8]) -> Vec<u8> {
    let size = |part: &[u8]| u32::try_from(part.len()).unwrap().to_le_bytes();
    let mut page = [size(name), size(description), [0; 4]].concat();
    page.extend(name);
    page.resize(24, 0);
    page.extend(description);
    page.resize(KERNEL_NOTE_SIZE, 0);
    page
}

#[test]
fn a_debugger_finds_the_memory_and_the_registers() {
    let memory = [
        MemoryRange {
            address: 0,
            size: 8192,
            position: MEMORY_POSITION,
            content_size: 8192,
        },
        MemoryRange {
            address: 1 << 32,
            size: 1 << 20,
            position: MEMORY_POSITION + 8192,
            content_size: 4096,
        },
    ];
    let registers = |first| {
        let mut values = [0; 34];
        values[0] = first;
        Registers::Aarch64(values)
    };
    let processors = [registers(7), registers(8)];
    let index = Index::new(&memory, &processors, Some(DESCRIPTION)).unwrap();
    let mut file = header(Machine::Aarch64, &index).to_vec();
    file.extend(index.as_bytes());

    assert_eq!(&file[..7], b"\x7fELF\x02\x01\x01");
    assert_eq!((number::<2>(&file, 16), number::<2>(&file, 18)), (4, 183));
    let table = number::<8>(&file, 32);
    assert_eq!(table % 8, 0);
    let entry_size = number::<2>(&file, 54);
    assert_eq!(number::<2>(&file, 56), 3);
    for (index, range) in (1..).zip(memory) {
        let entry = table + index * entry_size;
        assert_eq!(number::<4>(&file, entry), 1);
        assert_eq!(number::<8>(&file, entry + 8), range.position);
        assert_eq!(number::<8>(&file, entry + 24), range.address);
        assert_eq!(number::<8>(&file, entry + 32), range.content_size);
        assert_eq!(number::<8>(&file, entry + 40), range.size);
    }
    assert_eq!(number::<4>(&file, table), 4);
    let mut note = number::<8>(&file, table + 8);
    let end = note + number::<8>(&file, table + 32);
    // The size of `elf_prstatus` on aarch64.
    for (index, first) in [(1, 7), (2, 8)] {
        assert_eq!(number::<4>(&file, note + 4), 392);
        let contents = note + 12 + 8;
        assert_eq!(number::<4>(&file, contents + 32), index);
        assert_eq!(number::<8>(&file, contents + 112), first);
        note = contents + 392;
    }
    let rest = &file[usize::try_from(note).unwrap()..usize::try_from(end).unwrap()];
    assert_eq!(kernel_note(rest), Some(DESCRIPTION));
}

#[test]
fn the_number_of_memory_ranges_is_limited() {
    let range = MemoryRange {
        address: 0,
        size: 0,
        position: 0,
        content_size: 0,
    };
    let mut ranges = vec![range; MAX_RANGES];
    let index = Index::new(&ranges, &[], None).unwrap();
    // Readers of ELF files look elsewhere for the number if the field contains 0xffff.
    let header = header(Machine::X86_64, &index);
    assert_eq!(number::<2>(&header, 56), 0xfffe);
    ranges.push(range);
    assert_eq!(Index::new(&ranges, &[], None), None);
}

#[test]
fn the_registers_of_x86_have_the_size_of_linux() {
    let index = Index::new(&[], &[Registers::X86_64([0; 27])], None).unwrap();
    assert_eq!(number::<4>(index.as_bytes(), 56 + 4), 336);
}

#[test]
fn only_a_complete_description_of_a_kernel_is_found() {
    let name = b"VMCOREINFO\0";
    assert_eq!(kernel_note(&page(name, DESCRIPTION)), Some(DESCRIPTION));
    assert_eq!(kernel_note(&page(b"VMCOREINF0\0", DESCRIPTION)), None);
    assert_eq!(kernel_note(&page(b"VMCOREINFO\0\0", DESCRIPTION)), None);
    assert_eq!(kernel_note(&page(name, b"PAGESIZE=4096\n")), None);
    assert_eq!(kernel_note(&page(name, DESCRIPTION)[..40]), None);
    assert_eq!(kernel_note(&[0; KERNEL_NOTE_SIZE]), None);
}

#[test]
fn the_start_of_a_page_is_enough_to_skip_it() {
    let start = |page: &[u8]| may_be_kernel_note(page.first_chunk().unwrap());
    assert!(start(&page(b"VMCOREINFO\0", DESCRIPTION)));
    assert!(!start(&page(b"VMCOREINF0\0", DESCRIPTION)));
}

#[test]
fn only_a_printable_release_is_reported() {
    assert_eq!(kernel_release(DESCRIPTION).as_deref(), Some("6.18.53"));
    assert_eq!(kernel_release(b"OSRELEASE=\x1b[2J\n"), None);
    assert_eq!(kernel_release(b"OSRELEASE=\n"), None);
    assert_eq!(
        kernel_release(&[b"OSRELEASE=".as_slice(), &[b'6'; 65]].concat()),
        None
    );
}

/// Returns a file with the index at its start, and one page of memory.
fn streamed_file() -> Vec<u8> {
    let range = MemoryRange {
        address: 0,
        size: 8192,
        position: 4096,
        content_size: 4096,
    };
    let index = Index::new(&[range], &[], Some(DESCRIPTION)).unwrap();
    let mut file = header(Machine::X86_64, &index).to_vec();
    file.extend(index.as_bytes());
    file.resize(8192, 1);
    file
}

#[test]
fn an_incomplete_file_is_detected() {
    let file = streamed_file();
    for piece in [1, 63, 64, 100, 5000, 8192] {
        let mut size = ReceivedSize::default();
        for bytes in file[..8191].chunks(piece) {
            size.add(bytes);
        }
        assert!(!size.is_complete());
        size.add(&file[8191..]);
        assert!(size.is_complete(), "{piece}");
        assert_eq!(size.kernel_note(), Some(DESCRIPTION));
    }
    assert!(!ReceivedSize::default().is_complete());
    let mut another_format = file;
    another_format[0] = 0;
    let mut size = ReceivedSize::default();
    size.add(&another_format);
    assert!(!size.is_complete());
}

proptest! {
    #[test]
    fn any_start_of_a_file_is_accepted(start in proptest::collection::vec(any::<u8>(), 0..200)) {
        let mut size = ReceivedSize::default();
        size.add(b"\x7fELF");
        size.add(&start);
        let _ = size.is_complete();
    }

    #[test]
    fn any_page_is_accepted(page in proptest::collection::vec(any::<u8>(), 0..64)) {
        let _ = kernel_note(&page);
        let start = [&11_u32.to_le_bytes()[..], &page].concat();
        let _ = kernel_note(&start);
    }
}
