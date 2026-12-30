//! The installation of a sandbox profile.

use std::ffi::{CStr, CString, c_char, c_int};
use std::ptr;

// The functions are a part of the C library of macOS. Their header is public, but marks them as
// deprecated in favour of the App Sandbox, which requires an application bundle.
unsafe extern "C" {
    /// Installs a profile for this process. After an error, the result is not zero, and `message`
    /// contains a string that [`sandbox_free_error`] releases.
    fn sandbox_init(profile: *const c_char, flags: u64, message: *mut *mut c_char) -> c_int;

    /// Releases the message of an error.
    fn sandbox_free_error(message: *mut c_char);
}

/// Installs a profile for this process, which stays in force until the process ends.
///
/// # Errors
///
/// Fails with the message of the system if it rejects the profile.
pub(super) fn install(profile: &[u8]) -> Result<(), String> {
    let profile = CString::new(profile).map_err(|error| error.to_string())?;
    let mut message = ptr::null_mut();
    // SAFETY: both pointers are valid during the call. Without flags, the first one is the text of
    // a profile, and not the name of one.
    let result = unsafe { sandbox_init(profile.as_ptr(), 0, &raw mut message) };
    if result == 0 {
        return Ok(());
    }
    if message.is_null() {
        return Err("no reason is known".to_owned());
    }
    // SAFETY: after an error, the pointer refers to a string that ends with a zero byte, and that
    // nothing else changes.
    let reason = unsafe { CStr::from_ptr(message) };
    let reason = reason.to_string_lossy().trim_end().to_owned();
    // SAFETY: the message comes from `sandbox_init`, and is not used any more.
    unsafe { sandbox_free_error(message) };
    Err(reason)
}
