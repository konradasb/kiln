//! The environment variables of a process that a guest may take over.
//!
//! A process receives all variables of the program that starts it. They can contain credentials,
//! such as an access key of a cloud, and no process of a VM needs these. The system stores the
//! variables on the initial stack, where a removal by `unsetenv` leaves the text. This module
//! therefore overwrites it.
//!
//! Decision 0277 explains why the process does not start again with fewer variables instead.

use std::ffi::{CStr, c_char};
use std::ptr;

/// The variables that the processes of a VM keep: those that they or the programs that they start
/// read later, and the runtime directory, by which tests find all processes of a VM.
const KEPT: [&str; 13] = [
    "HOME",
    "KILN_CREATOR",
    "KILN_IMAGES",
    "KILN_LOG",
    "KILN_LOG_FORMAT",
    "KILN_PARENT",
    // The profiling runtime of LLVM refers to this text until the process ends.
    "LLVM_PROFILE_FILE",
    "PATH",
    "RUST_BACKTRACE",
    "RUST_LIB_BACKTRACE",
    "TMPDIR",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
];

/// The start of the names of other variables to keep. The dynamic linker of macOS refers to them.
const KEPT_PREFIX: Option<&str> = if cfg!(target_os = "macos") {
    Some("DYLD_")
} else {
    None
};

/// Removes all environment variables that the processes of a VM do not need, and overwrites their
/// text with zeros. Later forks of this process do not have them either.
///
/// Copies that the process has made before remain.
///
/// # Safety
///
/// This process must not have other threads, because they could read the variables at the same
/// time. It must not use references to the text of a variable, such as the result of `getenv`, and
/// must not have changed its variables with `setenv` or `putenv`. [`std::env::var_os`] returns a
/// copy.
pub unsafe fn forget_unneeded_variables() {
    // SAFETY: the caller guarantees that no other thread uses the variables.
    let Some(mut next) = ptr::NonNull::new(unsafe { variables() }) else {
        return;
    };
    let mut kept_end = next;
    loop {
        // SAFETY: the array ends with a null pointer, at which the loop ends, so `next` is within
        // it. No other thread changes the array.
        let variable = unsafe { next.read() };
        if variable.is_null() {
            break;
        }
        // SAFETY: each other pointer in the array refers to a text that ends with a zero. Nothing
        // changes it while the slice exists.
        let text = unsafe { CStr::from_ptr(variable) }.to_bytes();
        let length = text.len();
        if is_kept(text) {
            // SAFETY: `kept_end` is at most `next`, and thus within the array.
            unsafe {
                kept_end.write(variable);
                kept_end = kept_end.add(1);
            }
        } else {
            // SAFETY: the text has this length, and is in memory of this process that the system
            // has made writable for it. `text` is not used any more, and the caller guarantees the
            // same for all other references.
            unsafe { ptr::write_bytes(variable, 0, length) };
        }
        // SAFETY: `next` was not the end of the array.
        next = unsafe { next.add(1) };
    }
    // SAFETY: `kept_end` is at most `next`, which is the end of the array.
    unsafe { kept_end.write(ptr::null_mut()) };
}

/// Returns whether the processes of a VM keep this variable, which has the form `NAME=VALUE`.
fn is_kept(variable: &[u8]) -> bool {
    let name = variable.split(|byte| *byte == b'=').next();
    let name = name.unwrap_or_default();
    KEPT.iter().any(|kept| kept.as_bytes() == name)
        || KEPT_PREFIX.is_some_and(|prefix| name.starts_with(prefix.as_bytes()))
}

/// Returns the array of variables, which ends with a null pointer. Can be null.
///
/// # Safety
///
/// No other thread may change the variables.
#[cfg(target_os = "linux")]
unsafe fn variables() -> *mut *mut c_char {
    unsafe extern "C" {
        /// The array of variables of the C library.
        static environ: *mut *mut c_char;
    }
    // SAFETY: POSIX defines this variable with this type. The caller guarantees that nothing
    // changes its value at the same time.
    unsafe { environ }
}

/// Returns the array of variables, which ends with a null pointer. Can be null.
///
/// # Safety
///
/// No other thread may change the variables.
#[cfg(target_os = "macos")]
unsafe fn variables() -> *mut *mut c_char {
    // SAFETY: the function returns the address of the variable `environ`, which always exists. The
    // caller guarantees that nothing changes its value at the same time.
    unsafe { *libc::_NSGetEnviron() }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::{env, slice};

    use super::*;

    /// The environment variable that marks the process without other threads.
    const MARK: &str = "KILN_TEST_FORGETS_VARIABLES";

    /// The full name of the test that starts itself in another process.
    const NAME: &str = "environment::tests::only_the_needed_variables_remain";

    /// Returns the address and the length of each variable.
    fn places() -> Vec<(*mut c_char, usize)> {
        // SAFETY: the process of the test has no other thread that uses the variables.
        let mut next = unsafe { variables() };
        let mut places = Vec::new();
        // SAFETY: the loop ends at the null pointer at the end of the array.
        while let variable = unsafe { *next }
            && !variable.is_null()
        {
            // SAFETY: every other pointer refers to a text that ends with a zero.
            places.push((variable, unsafe { CStr::from_ptr(variable) }.count_bytes()));
            // SAFETY: this was not the end of the array.
            next = unsafe { next.add(1) };
        }
        places
    }

    /// Returns the bytes at such a place.
    fn text((start, length): (*mut c_char, usize)) -> Vec<u8> {
        // SAFETY: the memory of the variables exists until the process ends, and nothing changes it
        // while this function copies it.
        unsafe { slice::from_raw_parts(start.cast::<u8>(), length) }.to_vec()
    }

    #[test]
    fn only_the_needed_variables_remain() {
        if env::var_os(MARK).is_some() {
            let places = places();
            let before: Vec<_> = places.iter().map(|place| text(*place)).collect();
            // SAFETY: the main thread of the test program only waits for this one.
            unsafe { forget_unneeded_variables() };
            for (place, before) in places.iter().zip(before) {
                let after = text(*place);
                if is_kept(&before) {
                    assert_eq!(after, before);
                } else {
                    assert!(after.iter().all(|byte| *byte == 0), "{after:?}");
                }
            }
            assert!(env::vars_os().count() < places.len());
            assert_eq!(env::var_os("SECRET"), None);
            assert_eq!(env::var("PATH").unwrap(), "/a=b:/c");
            assert_eq!(env::var("XDG_RUNTIME_DIR").unwrap(), "");
            #[cfg(target_os = "linux")]
            {
                let listed = std::fs::read("/proc/self/environ").unwrap();
                let listed: Vec<_> = listed.split(|byte| *byte == 0).collect();
                assert!(listed.contains(&b"PATH=/a=b:/c".as_slice()));
                assert!(!listed.iter().any(|variable| variable.ends_with(b"token")));
            }
            println!("checked");
            return;
        }
        let output = Command::new(env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture", "--test-threads=1"])
            .env_clear()
            .envs([
                (MARK, "token"),
                ("AWS_SECRET_ACCESS_KEY", "token"),
                ("EMPTY", ""),
                ("PATH", "/a=b:/c"),
                ("PATH_OF_SECRET", "token"),
                ("SECRET", "PATH=token"),
                ("XDG_RUNTIME_DIR", ""),
            ])
            .output()
            .unwrap();
        let said = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success() && said.contains("checked"),
            "{said}"
        );
    }
}
