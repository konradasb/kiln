//! The program and the libraries in memory, for the place of a crash.
//!
//! The functions of the dynamic linker that return the library of an address take a lock, which the
//! interrupted thread may hold. A handler therefore reads the list that the linker maintains for
//! debuggers. The linker removes this list while it changes the libraries, and never frees the name
//! of a library that is still loaded.

use std::ffi::CStr;
use std::fmt::{self, Display, Formatter};
use std::mem;
use std::ops::Range;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

use libc::{c_char, load_command, mach_port_t, segment_command_64};

/// The request for the address of the list (`TASK_DYLD_INFO`).
const LIST_ADDRESS: u32 = 17;

/// The size of the answer in units of 32 bits. The first two are the address.
const ANSWER_SIZE: usize = 5;

/// The largest accepted number of libraries. A process of Kiln has less than 1000.
const MAX_IMAGES: u32 = 10_000;

/// The name of the segment with the instructions, padded with zeros.
const TEXT_SEGMENT: &[u8; 16] = b"__TEXT\0\0\0\0\0\0\0\0\0\0";

/// The list of the dynamic linker, or null before [`prepare`].
static LIST: AtomicPtr<List> = AtomicPtr::new(ptr::null_mut());

unsafe extern "C" {
    /// The start of the program in memory, defined by the linker.
    static _mh_execute_header: Header;
    /// The port of this process, which the C library sets before the start of the program.
    static mach_task_self_: mach_port_t;
}

/// The start of the list of the dynamic linker (`dyld_all_image_infos`).
#[repr(C)]
struct List {
    /// The version of the format. This part is the same in all versions.
    version: u32,
    /// The number of images.
    count: u32,
    /// The images, or null while the linker changes them.
    images: *const Image,
}

/// The header of an image (`mach_header_64`).
#[repr(C)]
struct Header {
    /// The number of the format, the processor and the type of the file.
    format: [u32; 4],
    /// The number of commands after the header.
    command_count: u32,
    /// The size of the commands, the flags and a reserved field.
    rest: [u32; 3],
}

/// The program or a library (`dyld_image_info`).
#[repr(C)]
struct Image {
    /// The start of the image in memory.
    header: *const Header,
    /// The path of the file.
    path: *const c_char,
    /// The modification time of the file.
    modified: usize,
}

/// The place of an instruction.
#[derive(Clone, Copy, Debug)]
pub(in crate::signals) enum Place {
    /// An offset in the program.
    Program(usize),
    /// An offset in a library with this file name.
    Library(&'static [u8], usize),
    /// An address in no known image.
    Unknown(usize),
}

/// Finds the list of the dynamic linker. Without it, a crash in a library is reported with its
/// address only.
pub(in crate::signals) fn prepare() {
    let mut answer = [0_u32; ANSWER_SIZE];
    let mut size = u32::try_from(ANSWER_SIZE).unwrap_or(0);
    // SAFETY: the kernel writes at most `size` units to `answer`, which has this size.
    let result = unsafe {
        let task = mach_task_self_;
        libc::task_info(
            task,
            LIST_ADDRESS,
            answer.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    let [low, high, ..] = answer;
    let address = u64::from(high) << 32 | u64::from(low);
    if let Ok(address) = usize::try_from(address)
        && result == 0
    {
        LIST.store(ptr::with_exposed_provenance_mut(address), Ordering::Relaxed);
    }
}

impl Place {
    /// Returns the place of an address. A signal handler can call this function, because it takes
    /// no lock and does not allocate.
    pub(in crate::signals) fn of(address: usize) -> Self {
        let program = &raw const _mh_execute_header;
        // SAFETY: the linker places the header at the start of the loaded program.
        if unsafe { text_of(program) }.contains(&address) {
            return Self::Program(address.wrapping_sub(program.addr()));
        }
        let library = images().iter().find_map(|image| {
            // SAFETY: the list contains only loaded images. Kiln never unloads a library.
            let text = unsafe { text_of(image.header) };
            text.contains(&address).then(|| {
                // SAFETY: the path is a C string that exists as long as the image.
                let path = unsafe { CStr::from_ptr(image.path) }.to_bytes();
                let name = path.rsplit(|byte| *byte == b'/').next();
                Self::Library(name.unwrap_or_default(), address.wrapping_sub(text.start))
            })
        });
        library.unwrap_or(Self::Unknown(address))
    }
}

impl Display for Place {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Program(offset) => write!(formatter, "kiln+{offset:#x}"),
            Self::Library(name, offset) => {
                write!(formatter, "{}+{offset:#x}", name.escape_ascii())
            }
            Self::Unknown(address) => write!(formatter, "{address:#x}, outside Kiln"),
        }
    }
}

/// Returns the loaded images, or none while the dynamic linker changes them.
fn images() -> &'static [Image] {
    let list = LIST.load(Ordering::Relaxed);
    if list.is_null() {
        return &[];
    }
    // SAFETY: the kernel returned the address of the list, which exists as long as the process.
    // Another thread can change the list, so the read is volatile.
    let List { count, images, .. } = unsafe { list.read_volatile() };
    if images.is_null() || count > MAX_IMAGES {
        return &[];
    }
    // SAFETY: the array has `count` elements. The linker replaces it only for a new library.
    unsafe { std::slice::from_raw_parts(images, usize::try_from(count).unwrap_or(0)) }
}

/// Returns the addresses of the instructions of an image, together with its header.
///
/// # Safety
///
/// `header` must be the start of a loaded image.
unsafe fn text_of(header: *const Header) -> Range<usize> {
    // SAFETY: the caller guarantees that this is the header.
    let count = unsafe { (*header).command_count };
    // SAFETY: the commands follow the header in the same segment.
    let mut command: *const load_command = unsafe { header.add(1) }.cast();
    for _ in 0..count {
        // SAFETY: the header has `count` commands, and each contains its own size.
        let load_command { cmd, cmdsize } = unsafe { command.read() };
        if cmd == libc::LC_SEGMENT_64 && is_large_enough(cmdsize) {
            // SAFETY: the type of the command is that of a segment, and so is its size.
            let segment: segment_command_64 =
                unsafe { command.cast::<segment_command_64>().read() };
            if segment.segname.map(c_char::cast_unsigned) == *TEXT_SEGMENT {
                let size = usize::try_from(segment.vmsize).unwrap_or(0);
                return header.addr()..header.addr().saturating_add(size);
            }
        }
        // SAFETY: the next command follows this one, or the loop ends.
        command = unsafe { command.byte_add(usize::try_from(cmdsize).unwrap_or(0)) };
    }
    0..0
}

/// Returns whether a command has room for a segment.
fn is_large_enough(size: u32) -> bool {
    usize::try_from(size).is_ok_and(|size| size >= mem::size_of::<segment_command_64>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[expect(
        clippy::as_conversions,
        reason = "a function has no other conversion to a pointer"
    )]
    fn the_place_of_an_address_names_its_image() {
        prepare();
        let place = |address| Place::of(address).to_string();
        assert!(place((prepare as *const ()).addr()).starts_with("kiln+0x"));
        let library = place((libc::getpid as *const ()).addr());
        assert!(
            library.starts_with("libsystem_kernel.dylib+0x"),
            "{library}"
        );
        assert_eq!(place(0x10), "0x10, outside Kiln");
    }
}
