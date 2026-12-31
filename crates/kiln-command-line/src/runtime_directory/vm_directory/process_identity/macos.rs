//! Queries about processes with the C library.

use std::ffi::CStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::mem::{MaybeUninit, size_of};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::ptr;

use libc::{PROC_PIDTBSDINFO, SZOMB, c_int, proc_bsdinfo, vinfo_stat, vnode_info};
use rustix::process::Pid;

/// The number of microseconds in a second.
const MICROSECONDS: u64 = 1_000_000;

/// The size of a UUID as text, including the terminating zero.
const UUID_SIZE: usize = 37;

/// The request for an open file, from `sys/proc_info.h`. The `libc` crate lacks it.
const PROC_PIDFDVNODEINFO: c_int = 1;

/// An open file of a process, called `vnode_fdinfo` in `sys/proc_info.h`.
#[repr(C)]
struct OpenFile {
    /// The flags and the position, called `proc_fileinfo`.
    _state: [u64; 3],
    /// The file.
    file: vnode_info,
}

/// Returns the ID of the current boot.
pub(super) fn boot_id() -> io::Result<String> {
    let mut text = [0_u8; UUID_SIZE];
    let mut size = text.len();
    let name = c"kern.bootsessionuuid";
    // SAFETY: the kernel writes at most `size` bytes to `text`, and changes no setting.
    let result = unsafe {
        let text = text.as_mut_ptr().cast();
        libc::sysctlbyname(name.as_ptr(), text, &raw mut size, ptr::null_mut(), 0)
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let text = CStr::from_bytes_until_nul(&text).map_err(io::Error::other)?;
    Ok(text.to_string_lossy().into_owned())
}

/// Returns the start time of a running process, in microseconds since 1970.
pub(super) fn start_time(id: u32) -> io::Result<u64> {
    let id = c_int::try_from(id).map_err(io::Error::other)?;
    let size = c_int::try_from(size_of::<proc_bsdinfo>()).map_err(io::Error::other)?;
    let mut information = MaybeUninit::<proc_bsdinfo>::uninit();
    // SAFETY: the kernel writes at most `size` bytes to `information`.
    let written = unsafe {
        let information = information.as_mut_ptr().cast();
        libc::proc_pidinfo(id, PROC_PIDTBSDINFO, 0, information, size)
    };
    if written != size {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel has written the whole structure.
    let information = unsafe { information.assume_init() };
    // The parent has not read the exit code yet.
    if information.pbi_status == SZOMB {
        return Err(ErrorKind::NotFound.into());
    }
    let seconds = information.pbi_start_tvsec.saturating_mul(MICROSECONDS);
    Ok(seconds.saturating_add(information.pbi_start_tvusec))
}

/// Returns whether a file is the standard input of a process. Fails if the process has ended, or if
/// the user may not examine it.
pub(crate) fn has_as_input(process: Pid, file: &Path) -> io::Result<bool> {
    let input = match standard_input_of(process) {
        // The input is a pipe or a socket.
        Err(error) if error.raw_os_error() == Some(libc::EBADF) => return Ok(false),
        input => input?,
    };
    let file = fs::metadata(file)?;
    Ok((u64::from(input.vst_dev), input.vst_ino) == (file.dev(), file.ino()))
}

/// Returns the metadata of the file that is the standard input of a process.
fn standard_input_of(process: Pid) -> io::Result<vinfo_stat> {
    let size = c_int::try_from(size_of::<OpenFile>()).map_err(io::Error::other)?;
    let mut file = MaybeUninit::<OpenFile>::uninit();
    // SAFETY: the kernel writes at most `size` bytes to `file`.
    let written = unsafe {
        let file = file.as_mut_ptr().cast();
        libc::proc_pidfdinfo(
            process.as_raw_nonzero().get(),
            0,
            PROC_PIDFDVNODEINFO,
            file,
            size,
        )
    };
    if written != size {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel has written the whole structure, which contains only integers.
    Ok(unsafe { file.assume_init() }.file.vi_stat)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::process::{Command, Stdio};

    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn the_standard_input_of_a_process_is_known() {
        let directory = TestDirectory::new("standard-input");
        let [lock, other] = ["lock", "other"].map(|name| directory.join(name));
        File::create(&lock).unwrap();
        File::create(&other).unwrap();
        let mut command = Command::new("sleep");
        let command = command.arg("60").stdin(File::open(&lock).unwrap());
        let mut process = command.spawn().unwrap();
        let id = Pid::from_child(&process);
        let is_input = [&lock, &other].map(|file| has_as_input(id, file).unwrap());
        process.kill().unwrap();
        process.wait().unwrap();
        assert_eq!(is_input, [true, false]);
        has_as_input(id, &lock).unwrap_err();

        let mut process = Command::new("sleep")
            .arg("60")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let is_input = has_as_input(Pid::from_child(&process), &lock).unwrap();
        process.kill().unwrap();
        process.wait().unwrap();
        assert!(!is_input);
    }
}
