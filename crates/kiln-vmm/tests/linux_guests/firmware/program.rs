//! UEFI applications without an operating system.

/// The first line of the program.
pub(super) const GREETING: &str = "the program of the disk runs\n";

/// The output of a round in which the PCI host bridge has the expected ID.
pub(super) const ROUND: &str = "+";

/// The output of any other round. No firmware prints this character.
pub(super) const WRONG_ROUND: &str = "\u{7}";

/// The code of the program. It selects the ID register of the PCI host bridge once, and reads the
/// register in 20 rounds of about 20 ms. Finally, it resets the machine. A snapshot in between must
/// therefore contain the selected register.
const CODE: &[u8] = &[
    0xfa, // cli
    0x66, 0xba, 0xf8, 0x0c, // mov dx, 0xcf8
    0xb8, 0x00, 0x00, 0x00, 0x80, // mov eax, 0x80000000
    0xef, // out dx, eax
    0x48, 0x8d, 0x35, 60, 0x00, 0x00, 0x00, // lea rsi, [rip + the greeting]
    0x66, 0xba, 0xf8, 0x03, // mov dx, 0x3f8
    // Prints the greeting.
    0xac, // lodsb
    0x84, 0xc0, // test al, al
    0x74, 0x03, // jz to the rounds
    0xee, // out dx, al
    0xeb, 0xf8, // jmp to the next character
    0xbb, 0x14, 0x00, 0x00, 0x00, // mov ebx, 20
    // A round.
    0xb9, 0x00, 0x00, 0x10, 0x00, // mov ecx, 0x100000
    0xf3, 0x90, // pause
    0xff, 0xc9, // dec ecx
    0x75, 0xfa, // jnz to the pause
    0x66, 0xba, 0xfc, 0x0c, // mov dx, 0xcfc
    0xed, // in eax, dx
    0x3d, 0x86, 0x80, 0x57, 0x0d, // cmp eax, 0x0d578086
    0xb0, b'+', // mov al, '+'
    0x74, 0x02, // je to the output
    0xb0, 0x07, // mov al, 7
    0x66, 0xba, 0xf8, 0x03, // mov dx, 0x3f8
    0xee, // out dx, al
    0xff, 0xcb, // dec ebx
    0x75, 0xdc, // jnz to the next round
    // Resets the machine.
    0xb0, 0xfe, // mov al, 0xfe
    0xe6, 0x64, // out 0x64, al
    0xf4, // hlt
    0xeb, 0xfd, // jmp to the halt
];

/// The alignment of the parts of the file.
const FILE_ALIGNMENT: usize = 0x200;

/// The address of the code, relative to the start of the image.
const CODE_ADDRESS: u32 = 0x1000;

/// Returns the program with its greeting.
pub(super) fn program() -> Vec<u8> {
    application(&[CODE, GREETING.as_bytes(), &[0]].concat())
}

/// Returns a PE file with one section, which contains this code of at most 512 bytes.
pub(super) fn application(code: &[u8]) -> Vec<u8> {
    assert!(code.len() <= FILE_ALIGNMENT);
    let mut code = code.to_vec();
    code.resize(FILE_ALIGNMENT, 0);
    let mut file = headers();
    file.resize(FILE_ALIGNMENT, 0);
    file.extend(code);
    file
}

/// Returns the headers of the file.
fn headers() -> Vec<u8> {
    /// The offset of the PE header.
    const PE_HEADER: usize = 64;
    /// The number of data directories, which are all empty.
    const DIRECTORIES: usize = 16;
    let alignment = u32::try_from(FILE_ALIGNMENT).unwrap();
    let mut headers = b"MZ".to_vec();
    headers.resize(PE_HEADER - 4, 0);
    headers.extend(u32::try_from(PE_HEADER).unwrap().to_le_bytes());
    headers.extend(b"PE\0\0");
    // The processor, and the number of sections.
    words(&mut headers, &[0x8664, 1]);
    numbers(&mut headers, &[0, 0, 0]);
    // The size of the next header, and the flags of a 64-bit program.
    words(&mut headers, &[240, 0x22]);
    // The format of 64-bit programs, the sizes of code and data, and the entry point.
    words(&mut headers, &[0x20b, 0]);
    numbers(&mut headers, &[alignment, 0, 0, CODE_ADDRESS, CODE_ADDRESS]);
    // The preferred address, which is unused, and the alignments in memory and in the file.
    numbers(&mut headers, &[0, 0, 0x1000, alignment]);
    // Versions, the sizes of the image and of the headers, and a checksum.
    numbers(&mut headers, &[0, 0, 0, 0, 0x2000, alignment, 0]);
    // The subsystem of UEFI applications.
    words(&mut headers, &[10, 0]);
    // The sizes of stack and heap, which are unused.
    numbers(&mut headers, &[0; 9]);
    numbers(&mut headers, &[u32::try_from(DIRECTORIES).unwrap()]);
    headers.resize(headers.len() + DIRECTORIES * 8, 0);
    // The section.
    headers.extend(b".text\0\0\0");
    numbers(
        &mut headers,
        &[alignment, CODE_ADDRESS, alignment, alignment, 0, 0, 0],
    );
    // The section contains executable code.
    numbers(&mut headers, &[0x6000_0020]);
    headers
}

/// Appends 16-bit numbers.
fn words(bytes: &mut Vec<u8>, words: &[u16]) {
    bytes.extend(words.iter().flat_map(|word| word.to_le_bytes()));
}

/// Appends 32-bit numbers.
fn numbers(bytes: &mut Vec<u8>, numbers: &[u32]) {
    bytes.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
}
