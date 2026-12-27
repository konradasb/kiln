//! The functions that EFI provides to the running kernel (runtime services).
//!
//! `GetTime` returns the time of the clock. All other functions report that they are not supported.
//! The kernel calls the functions with the regions of the memory map mapped at their physical
//! addresses.

use kiln_bus::BusRange;
use kiln_units::{ByteSize, GuestAddress};

use crate::{Contents, EfiError, table_header};

/// The signature of the table.
const SIGNATURE: [u8; 8] = *b"RUNTSERV";

/// The number of functions after `GetTime`.
const OTHER_FUNCTIONS: usize = 13;

/// `EFI_STATUS GetTime(EFI_TIME *time, EFI_TIME_CAPABILITIES *capabilities)`. The address of the
/// clock follows [`UNSUPPORTED`].
///
/// The clock is read with two instructions, because KVM does not emulate `ldp`.
const GET_TIME: [u32; 11] = [
    0x5800_01c2, // ldr  x2, clock
    0xf940_0043, // ldr  x3, [x2]
    0xf940_0444, // ldr  x4, [x2, #8]
    0xf900_0003, // str  x3, [x0]
    0xf900_0404, // str  x4, [x0, #8]
    0xb400_0081, // cbz  x1, 1f
    0x5280_0025, // mov  w5, #1              the resolution is 1 Hz
    0x2900_7c25, // stp  w5, wzr, [x1]       the accuracy is unknown
    0x3900_203f, // strb wzr, [x1, #8]       setting the time does not clear fractions
    0xd280_0000, // 1: mov x0, #0            EFI_SUCCESS
    0xd65f_03c0, // ret
];

/// A function that is not supported.
const UNSUPPORTED: [u32; 3] = [
    0xd280_0060, // mov  x0, #3              EFI_UNSUPPORTED
    0xf2f0_0000, // movk x0, #0x8000, lsl #48
    0xd65f_03c0, // ret
];

/// Returns the table with the implemented functions, as a bit for each function. Linux uses the
/// clock only if the functions for reading and setting the time are present.
pub(crate) fn implemented() -> [u8; 8] {
    /// The version of the table, which has 16 bits.
    const VERSION: u64 = 1;
    /// The size of the table, which has 16 bits.
    const SIZE: u64 = 8;
    /// The functions `GetTime` and `SetTime`.
    const TIME: u64 = 0b11;
    (VERSION | SIZE << 16 | TIME << 32).to_le_bytes()
}

/// Appends the functions and their table. Returns the address of the table.
pub(crate) fn add(contents: &mut Contents, clock: BusRange) -> Result<GuestAddress, EfiError> {
    let code = [&GET_TIME[..], &UNSUPPORTED].concat();
    let mut code: Vec<_> = code.into_iter().flat_map(u32::to_le_bytes).collect();
    code.extend(clock.start.to_le_bytes());
    let get_time = contents.add(&code)?;
    let size = ByteSize::from_usize(size_of_val(&GET_TIME));
    let unsupported = get_time.checked_add(size).ok_or(EfiError::TooLarge)?;
    let mut functions = vec![get_time];
    functions.extend([unsupported; OTHER_FUNCTIONS]);
    let functions: Vec<_> = functions
        .into_iter()
        .flat_map(|address| address.as_u64().to_le_bytes())
        .collect();
    contents.add(&table_header::table(SIGNATURE, &functions))
}
