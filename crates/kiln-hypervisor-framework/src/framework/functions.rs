//! The functions of the framework, with their C types.
//!
//! The functions are loaded at run time. The same program therefore starts on versions of macOS
//! that lack some of them, where it can only be the client of another host.

use std::ffi::{CStr, c_void};
use std::io;
use std::mem;
use std::sync::OnceLock;

use kiln_hypervisor::HypervisorError;

use super::NAME;

/// The path of the framework. The file is in the cache of the dynamic linker, and not on the disk.
const PATH: &CStr = c"/System/Library/Frameworks/Hypervisor.framework/Hypervisor";

/// A configuration object (`hv_vm_config_t`, `hv_vcpu_config_t` or `hv_gic_config_t`), or a state
/// (`hv_gic_state_t`).
pub(super) type Object = *mut c_void;

/// The reason for an exit, with the details of an exception (`hv_vcpu_exit_t`).
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(super) struct VcpuExit {
    /// The reason (`hv_exit_reason_t`).
    pub(super) reason: u32,
    /// The syndrome of the exception, in the format of `ESR_EL2`.
    pub(super) syndrome: u64,
    /// The virtual address of a failed access.
    pub(super) virtual_address: u64,
    /// The guest physical address of a failed access.
    pub(super) physical_address: u64,
}

/// A vector register (`hv_simd_fp_uchar16_t`), which C functions receive in a vector register.
pub(super) type Vector = std::arch::aarch64::uint8x16_t;

/// Defines the structure [`Functions`] from the declarations of the functions.
macro_rules! functions {
    ($(fn $name:ident($($argument:ident: $type:ty),*) -> $result:ty;)*) => {
        /// The functions of the framework, with their original names.
        #[expect(
            improper_ctypes_definitions,
            reason = "the vector type has the size and the registers of the C type"
        )]
        #[derive(Debug)]
        pub(super) struct Functions {
            $(
                #[doc = concat!("`", stringify!($name), "`")]
                pub(super) $name: unsafe extern "C" fn($($argument: $type),*) -> $result,
            )*
        }

        impl Functions {
            /// Loads all functions.
            fn load() -> Result<Self, MissingPart> {
                let library = open_library()?;
                Ok(Self {
                    $($name: {
                        let name = concat!(stringify!($name), "\0");
                        let address = find_function(library, name)?;
                        // SAFETY: the address is that of the function with this name, whose
                        // declaration in the headers of the framework has these types. A function
                        // pointer has the size of a data pointer.
                        unsafe {
                            mem::transmute::<
                                *mut c_void,
                                unsafe extern "C" fn($($type),*) -> $result,
                            >(address)
                        }
                    },)*
                })
            }
        }
    };
}

functions! {
    fn hv_vm_get_max_vcpu_count(count: *mut u32) -> i32;
    fn hv_vm_config_create() -> Object;
    fn hv_vm_config_get_max_ipa_size(bits: *mut u32) -> i32;
    fn hv_vm_config_set_ipa_size(config: Object, bits: u32) -> i32;
    fn hv_vm_config_set_ipa_granule(config: Object, granule: u32) -> i32;
    fn hv_vm_create(config: Object) -> i32;
    fn hv_vm_destroy() -> i32;
    fn hv_vm_map(host: *mut c_void, guest: u64, size: usize, flags: u64) -> i32;
    fn hv_vm_unmap(guest: u64, size: usize) -> i32;
    fn hv_vm_protect(guest: u64, size: usize, flags: u64) -> i32;
    fn hv_vcpu_config_create() -> Object;
    fn hv_vcpu_config_get_feature_reg(config: Object, register: u32, value: *mut u64) -> i32;
    fn hv_vcpu_create(vcpu: *mut u64, exit: *mut *const VcpuExit, config: Object) -> i32;
    fn hv_vcpu_destroy(vcpu: u64) -> i32;
    fn hv_vcpu_run(vcpu: u64) -> i32;
    fn hv_vcpus_exit(vcpus: *mut u64, count: u32) -> i32;
    fn hv_vcpu_get_reg(vcpu: u64, register: u32, value: *mut u64) -> i32;
    fn hv_vcpu_set_reg(vcpu: u64, register: u32, value: u64) -> i32;
    fn hv_vcpu_get_sys_reg(vcpu: u64, register: u16, value: *mut u64) -> i32;
    fn hv_vcpu_set_sys_reg(vcpu: u64, register: u16, value: u64) -> i32;
    fn hv_vcpu_get_simd_fp_reg(vcpu: u64, register: u32, value: *mut Vector) -> i32;
    fn hv_vcpu_set_simd_fp_reg(vcpu: u64, register: u32, value: Vector) -> i32;
    fn hv_vcpu_set_vtimer_offset(vcpu: u64, offset: u64) -> i32;
    fn hv_gic_config_create() -> Object;
    fn hv_gic_config_set_distributor_base(config: Object, address: u64) -> i32;
    fn hv_gic_config_set_redistributor_base(config: Object, address: u64) -> i32;
    fn hv_gic_config_set_msi_region_base(config: Object, address: u64) -> i32;
    fn hv_gic_config_set_msi_interrupt_range(config: Object, first: u32, count: u32) -> i32;
    fn hv_gic_create(config: Object) -> i32;
    fn hv_gic_reset() -> i32;
    fn hv_gic_send_msi(address: u64, interrupt: u32) -> i32;
    fn hv_gic_set_spi(interrupt: u32, level: bool) -> i32;
    fn hv_gic_get_distributor_reg(register: u16, value: *mut u64) -> i32;
    fn hv_gic_state_create() -> Object;
    fn hv_gic_state_get_size(state: Object, size: *mut usize) -> i32;
    fn hv_gic_state_get_data(state: Object, data: *mut c_void) -> i32;
    fn hv_gic_set_state(data: *const c_void, size: usize) -> i32;
    fn hv_gic_get_icc_reg(vcpu: u64, register: u16, value: *mut u64) -> i32;
    fn hv_gic_set_icc_reg(vcpu: u64, register: u16, value: u64) -> i32;
}

unsafe extern "C" {
    /// Releases an object of a system library.
    fn os_release(object: Object);
}

/// A part of the framework that this version of macOS lacks.
#[derive(Clone, Copy, Debug)]
enum MissingPart {
    /// The framework itself.
    Library,
    /// One of its functions.
    Function,
}

/// Returns the functions of the framework.
///
/// # Errors
///
/// Fails if this version of macOS lacks the framework or one of the functions.
pub(super) fn functions() -> Result<&'static Functions, HypervisorError> {
    static FUNCTIONS: OnceLock<Result<Functions, MissingPart>> = OnceLock::new();
    match FUNCTIONS.get_or_init(Functions::load) {
        Ok(functions) => Ok(functions),
        Err(MissingPart::Library) => Err(HypervisorError::Open {
            interface: NAME,
            source: io::ErrorKind::NotFound.into(),
        }),
        Err(MissingPart::Function) => Err(HypervisorError::Open {
            interface: NAME,
            source: io::Error::new(io::ErrorKind::Unsupported, "Kiln requires macOS 26"),
        }),
    }
}

/// Opens the framework, which stays open until the process ends.
fn open_library() -> Result<*mut c_void, MissingPart> {
    // SAFETY: the path is a C string. The initialisation functions of a library of macOS have no
    // requirements.
    let library = unsafe { libc::dlopen(PATH.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    if library.is_null() {
        return Err(MissingPart::Library);
    }
    Ok(library)
}

/// Returns the address of a function. The name ends with a zero byte.
fn find_function(library: *mut c_void, name: &str) -> Result<*mut c_void, MissingPart> {
    let name = CStr::from_bytes_with_nul(name.as_bytes()).map_err(|_| MissingPart::Function)?;
    // SAFETY: the library is open, and the name is a C string.
    let address = unsafe { libc::dlsym(library, name.as_ptr()) };
    if address.is_null() {
        return Err(MissingPart::Function);
    }
    Ok(address)
}

/// An object that this process owns.
#[derive(Debug)]
pub(super) struct OwnedObject(Object);

impl OwnedObject {
    /// Creates an object.
    ///
    /// # Safety
    ///
    /// `create` must be a function of the framework that returns a new object, or a null pointer.
    pub(super) unsafe fn new(
        create: unsafe extern "C" fn() -> Object,
    ) -> Result<Self, HypervisorError> {
        // SAFETY: such a function has no requirements.
        let object = unsafe { create() };
        if object.is_null() {
            return Err(HypervisorError::Refused {
                action: "create a configuration",
                source: io::ErrorKind::OutOfMemory.into(),
            });
        }
        Ok(Self(object))
    }

    /// Returns the object for a call of the framework.
    pub(super) fn get(&self) -> Object {
        self.0
    }
}

impl Drop for OwnedObject {
    fn drop(&mut self) {
        // SAFETY: this structure owns the only reference to the object.
        unsafe { os_release(self.0) };
    }
}
