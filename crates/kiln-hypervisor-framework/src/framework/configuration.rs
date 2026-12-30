//! The properties of the host that the framework reports without a VM.

use std::ptr;

use kiln_hypervisor::HypervisorError;

use super::check;
use super::functions::{OwnedObject, functions, mach_absolute_time};

/// Returns the maximum number of vCPUs per VM.
pub(crate) fn max_vcpus() -> Result<u32, HypervisorError> {
    let mut count = 0;
    // SAFETY: the function writes one number.
    let result = unsafe { (functions()?.hv_vm_get_max_vcpu_count)(&raw mut count) };
    check("report the maximum number of vCPUs", result)?;
    Ok(count)
}

/// Returns the maximum size of guest addresses in bits.
pub(crate) fn max_address_bits() -> Result<u32, HypervisorError> {
    let mut bits = 0;
    // SAFETY: the function writes one number.
    let result = unsafe { (functions()?.hv_vm_config_get_max_ipa_size)(&raw mut bits) };
    check("report the size of guest addresses", result)?;
    Ok(bits)
}

/// Returns the counter of the host to which [`ThreadVcpu::set_counter_offset`] refers.
///
/// [`ThreadVcpu::set_counter_offset`]: super::ThreadVcpu::set_counter_offset
pub(crate) fn host_time() -> u64 {
    mach_absolute_time()
}

/// Returns the initial value of a feature register in each vCPU. `number` is a value of the C type
/// `hv_feature_reg_t`.
pub(crate) fn feature_register(number: u32) -> Result<u64, HypervisorError> {
    let functions = functions()?;
    // SAFETY: the function creates a configuration.
    let configuration = unsafe { OwnedObject::new(functions.hv_vcpu_config_create) }?;
    let mut value = 0;
    // SAFETY: the configuration exists, and the function writes one value.
    let result = unsafe {
        (functions.hv_vcpu_config_get_feature_reg)(
            configuration.get(),
            number,
            ptr::from_mut(&mut value),
        )
    };
    check("report the features of the processor", result)?;
    Ok(value)
}
