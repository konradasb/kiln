//! Booting on x86-64.
//!
//! All boot parameters are below 640 KiB:
//!
//! | Address | Contents |
//! |---|---|
//! | `0x10` | The pointer to the MP table |
//! | `0x1000` | The zero page, or the PVH start info with its lists |
//! | `0x2000` | The global descriptor table |
//! | `0x3000` to `0x5fff` | The page tables |
//! | `0x10000` | The MP table |
//! | `0x20000` | The kernel command line |
//!
//! The reset vector at `0xffff0` contains code that resets the machine.

mod entry_state;
mod kernel;
mod memory_map;
mod mp_table;
mod reset_vector;
mod start_info;
mod zero_page;

use std::fs::File;

use kiln_memory::{GuestMemory, RamRange};
use kiln_units::GuestAddress;

pub use entry_state::EntryState;
pub use mp_table::Processors;
pub use reset_vector::ResetRegister;

use crate::arguments::check_arguments;
use crate::early_memory::{early_memory, without};
use crate::image_loading::Image;
use crate::{BootError, BootSources, GuestImages, PreparedGuest, embedded_parts, initramfs};
use kernel::{Entry, Kernel};
use memory_map::{MapEntry, memory_map};

/// The error message for a file in another format.
pub(crate) const UNKNOWN_FORMAT: &str = "the kernel is neither an x86-64 ELF file nor a bzImage";

/// The error message for firmware in another format.
pub(crate) const UNKNOWN_FIRMWARE_FORMAT: &str =
    "the firmware is not an ELF file with a PVH entry point, such as CLOUDHV.fd of EDK2";

/// The address of the zero page or the PVH start info.
const PARAMETERS: GuestAddress = GuestAddress::new(0x1000);

/// The address of the kernel command line.
const ARGUMENTS: GuestAddress = GuestAddress::new(0x2_0000);

/// The maximum length of the command line of Linux, without the terminating zero. A bzImage
/// specifies its own limit.
const ARGUMENTS_LIMIT: u32 = 2047;

/// The end of the 32-bit address space, which is the limit for the initramfs of an ELF kernel.
const FOUR_GIB: GuestAddress = GuestAddress::new(1 << 32);

/// The firmware tables of the machine.
#[derive(Clone, Copy, Debug, Default)]
pub struct FirmwareTables {
    /// The address of the root pointer of the ACPI tables, if they exist.
    pub acpi_root: Option<GuestAddress>,
    /// The processors for the MP table, which is written only with this information.
    pub processors: Option<Processors>,
    /// The register for the code at the reset vector, which is written only with this information.
    pub reset: Option<ResetRegister>,
}

/// The boot parameters, independent of the protocol.
struct Parameters {
    /// The range of the initramfs.
    initramfs: Option<RamRange>,
    /// The memory map.
    memory_map: Vec<MapEntry>,
    /// The address of the root pointer of the ACPI tables.
    acpi_root: Option<GuestAddress>,
}

/// The plan of a boot. The sources are valid, and guest memory is unchanged.
#[derive(Debug)]
pub struct BootPlan<'a> {
    /// The kernel, or the firmware.
    kernel: Kernel<'a>,
    /// The initramfs, if there is one.
    initramfs: Option<Image<'a>>,
    /// The kernel command line.
    arguments: &'a str,
}

/// Validates the sources, and determines their positions.
pub(crate) fn plan<'a>(
    memory: &GuestMemory,
    sources: &BootSources<'a>,
) -> Result<BootPlan<'a>, BootError> {
    let kernel = kernel::place(memory, sources.kernel)?;
    let (arguments_limit, initramfs_limit) = match &kernel.entry {
        Entry::Linux {
            header: Some(header),
            ..
        } => (header.arguments_limit(), header.last_initramfs_address()),
        _ => (ARGUMENTS_LIMIT, FOUR_GIB),
    };
    let initramfs = embedded_parts::initramfs(sources)?
        .map(|part| initramfs::place(memory, part, &kernel.placed, initramfs_limit))
        .transpose()?;
    check_arguments(sources.arguments, arguments_limit)?;
    Ok(BootPlan {
        kernel,
        initramfs,
        arguments: sources.arguments,
    })
}

/// Validates firmware, and determines its position. The firmware finds the kernel and its arguments
/// itself.
pub(crate) fn plan_firmware<'a>(
    memory: &GuestMemory,
    firmware: &'a File,
) -> Result<BootPlan<'a>, BootError> {
    Ok(BootPlan {
        kernel: kernel::place_firmware(memory, firmware)?,
        initramfs: None,
        arguments: "",
    })
}

impl<'a> BootPlan<'a> {
    /// Returns the initial state of the first vCPU.
    #[must_use]
    pub fn entry(&self) -> EntryState {
        match self.kernel.entry {
            Entry::Pvh(address) => EntryState::protected_mode(address, PARAMETERS),
            Entry::Linux { address, .. } => EntryState::long_mode(address, PARAMETERS),
        }
    }

    /// Writes the boot parameters to guest memory. This must be the memory for which the plan was
    /// created. The memory must be zeroed, except for the ACPI tables.
    ///
    /// The images are not loaded yet, except for parts in the first 2 MiB.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, or the guest has too little memory for the tables.
    pub fn write(
        self,
        memory: &GuestMemory,
        tables: &FirmwareTables,
    ) -> Result<PreparedGuest<'a>, BootError> {
        let Self {
            kernel,
            initramfs,
            arguments,
        } = self;
        let mut images = GuestImages::default();
        // Linux unpacks the initramfs late in its boot, so the kernel is loaded first.
        images.add(initramfs.as_slice(), memory)?;
        images.add(&kernel.placed.images, memory)?;
        memory.write_bytes(ARGUMENTS, &[arguments.as_bytes(), &[0]].concat())?;
        if let Some(processors) = tables.processors {
            mp_table::write(memory, processors)?;
        }
        if let Some(register) = tables.reset {
            reset_vector::write(memory, register)?;
        }
        let parameters = Parameters {
            initramfs: initramfs.map(|image| RamRange {
                start: image.address,
                size: image.size,
            }),
            memory_map: memory_map(memory),
            acpi_root: tables.acpi_root,
        };
        match &kernel.entry {
            Entry::Pvh(_) => start_info::write(memory, &parameters)?,
            Entry::Linux { header, .. } => {
                zero_page::write(memory, &parameters, header.as_deref())?;
                entry_state::write_tables(memory)?;
            }
        }
        let early_memory = without(&early_memory(memory, &kernel.placed), images.holes());
        Ok(PreparedGuest {
            images,
            early_memory,
        })
    }
}
