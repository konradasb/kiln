//! The table of interrupt controllers and vCPUs (MADT).

mod aarch64;
mod x86_64;

pub(crate) use aarch64::TRANSLATION_SERVICE;
pub(crate) use x86_64::local_apic;

use crate::{AcpiError, Architecture, Platform, table};

/// The version of the table in ACPI 6.5.
const REVISION: u8 = 6;

/// Returns the table.
pub(crate) fn table(platform: &Platform) -> Result<Vec<u8>, AcpiError> {
    let hotplug = platform.processors;
    let content = match &platform.architecture {
        Architecture::X86_64(hardware) => x86_64::content(hardware, hotplug)?,
        Architecture::Aarch64(hardware) => aarch64::content(hardware, hotplug)?,
    };
    table::table(*b"APIC", REVISION, &content)
}
