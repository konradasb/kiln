//! Notes: the parts of a core file that are not memory.

use crate::processor::Registers;

/// The name of notes with a format of the Linux kernel for processes.
const PROCESS_NOTE_NAME: &[u8] = b"CORE\0";
/// The type of the note with the state of a thread, or of a CPU in the dump of a machine.
const STATUS: u32 = 1;

/// The name of the note with the description of a Linux kernel.
pub(crate) const KERNEL_NOTE_NAME: &[u8] = b"VMCOREINFO\0";

/// The offset of the process ID in the state of a thread.
const PROCESS_ID_OFFSET: usize = 32;
/// The offset of the registers in the state of a thread.
const REGISTERS_OFFSET: usize = 112;

/// A note.
#[derive(Debug)]
pub(crate) struct Note {
    /// The name, which defines the meaning of the type.
    name: &'static [u8],
    /// The type.
    kind: u32,
    /// The contents.
    contents: Vec<u8>,
}

impl Note {
    /// Returns the note with the registers of a CPU, in the structure `elf_prstatus` of Linux.
    /// `number` starts at 1.
    pub(crate) fn of_processor(number: u32, registers: &Registers) -> Self {
        let mut contents = vec![0; PROCESS_ID_OFFSET];
        contents.extend(number.to_le_bytes());
        contents.resize(REGISTERS_OFFSET, 0);
        contents.extend(
            registers
                .values()
                .iter()
                .flat_map(|value| value.to_le_bytes()),
        );
        // Whether a note with floating-point registers follows, and padding.
        contents.extend(0_u64.to_le_bytes());
        Self {
            name: PROCESS_NOTE_NAME,
            kind: STATUS,
            contents,
        }
    }

    /// Returns the note with the description of a Linux kernel.
    pub(crate) fn of_kernel(contents: &[u8]) -> Self {
        Self {
            name: KERNEL_NOTE_NAME,
            kind: 0,
            contents: contents.to_vec(),
        }
    }

    /// Appends the note to the file.
    pub(crate) fn write(&self, bytes: &mut Vec<u8>) {
        let size = |part: &[u8]| u32::try_from(part.len()).unwrap_or(u32::MAX);
        bytes.extend(size(self.name).to_le_bytes());
        bytes.extend(size(&self.contents).to_le_bytes());
        bytes.extend(self.kind.to_le_bytes());
        for part in [self.name, &self.contents] {
            bytes.extend(part);
            bytes.resize(bytes.len().next_multiple_of(4), 0);
        }
    }
}
