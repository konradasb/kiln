//! The calls of Linux that a handler uses.

use std::fmt::{self, Display, Formatter};
use std::ptr;

use libc::{c_int, siginfo_t, ucontext_t};

/// The signals of a stack overflow.
pub(super) const STACK_OVERFLOW: &[c_int] = &[libc::SIGSEGV];

/// The largest size of a thread name in bytes, including the terminating zero.
const THREAD_NAME_SIZE: usize = 16;

unsafe extern "C" {
    /// The start of the program in memory, defined by the linker.
    static __ehdr_start: u8;
}

/// Does nothing, because the place of a crash needs no preparation.
pub(super) fn prepare() {}

/// The place of an instruction, as an offset in the program, which contains all its libraries.
pub(super) struct Place(usize);

impl Place {
    /// Returns the place of an address.
    pub(super) fn of(address: usize) -> Self {
        Self(address.wrapping_sub((&raw const __ehdr_start).addr()))
    }
}

impl Display for Place {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "kiln+{:#x}", self.0)
    }
}

/// Returns whether a process sent the signal.
pub(super) fn is_sent(info: &siginfo_t) -> bool {
    info.si_code <= 0
}

/// Does nothing, because the handler returns only after a fault, which then occurs again.
pub(super) fn repeat(_signal: c_int) {}

/// The registers that locate an interrupted thread.
pub(super) struct Registers {
    /// The instruction pointer.
    pub(super) instruction: usize,
    /// The stack pointer.
    pub(super) stack: usize,
}

impl Registers {
    /// Returns those of an interrupted thread.
    #[cfg(target_arch = "x86_64")]
    pub(super) fn of(context: &ucontext_t) -> Self {
        let register = |number: c_int| {
            let number = usize::try_from(number).ok();
            let value = number.and_then(|number| context.uc_mcontext.gregs.get(number));
            value.map_or(0, |value| {
                usize::try_from(value.cast_unsigned()).unwrap_or(0)
            })
        };
        Self {
            instruction: register(libc::REG_RIP),
            stack: register(libc::REG_RSP),
        }
    }

    /// Returns those of an interrupted thread.
    #[cfg(target_arch = "aarch64")]
    pub(super) fn of(context: &ucontext_t) -> Self {
        Self {
            instruction: usize::try_from(context.uc_mcontext.pc).unwrap_or(0),
            stack: usize::try_from(context.uc_mcontext.sp).unwrap_or(0),
        }
    }
}

/// Returns the name of this thread, padded with zeros. The name comes from the kernel, because the
/// standard library may allocate memory for the same request.
pub(crate) fn thread_name() -> [u8; THREAD_NAME_SIZE] {
    let mut name = [0; THREAD_NAME_SIZE];
    // SAFETY: the kernel writes at most 16 bytes, which is the size of the array.
    unsafe { libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr()) };
    name
}

/// Writes to standard error without a lock, and without blocking on a full pipe.
pub(crate) fn write(text: &[u8]) {
    let part = libc::iovec {
        iov_base: text.as_ptr().cast_mut().cast(),
        iov_len: text.len(),
    };
    let (file, count, end) = (libc::STDERR_FILENO, 1, -1_i64);
    let how = libc::RWF_NOWAIT;
    // SAFETY: the kernel reads one part, which is `text`, and writes to no memory. The position -1
    // selects the current offset of the file.
    let result = unsafe {
        libc::syscall(
            libc::SYS_pwritev2,
            file,
            &raw const part,
            count,
            end,
            end,
            how,
        )
    };
    // Some files and terminals do not support `RWF_NOWAIT`, and before Linux 6.4, pipes do not.
    if result == -1 && last_error() != libc::EAGAIN && accepts_text(file) {
        // SAFETY: the kernel reads `text`, and writes to no memory.
        unsafe { libc::write(file, text.as_ptr().cast(), text.len()) };
    }
}

/// Returns whether a write to a file does not block. A pipe that accepts any data accepts a
/// message, because a message is smaller than a page.
fn accepts_text(file: c_int) -> bool {
    let mut request = libc::pollfd {
        fd: file,
        events: libc::POLLOUT,
        revents: 0,
    };
    let at_once = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let (count, no_mask, mask_size) = (1_usize, ptr::null::<libc::sigset_t>(), 0_usize);
    // SAFETY: the kernel reads the time, and reads and writes one request. Both are local.
    let ready = unsafe {
        libc::syscall(
            libc::SYS_ppoll,
            &raw mut request,
            count,
            &raw const at_once,
            no_mask,
            mask_size,
        )
    };
    ready != 0
}

/// Returns the error number of the last failed call.
fn last_error() -> c_int {
    // SAFETY: the C library returns a valid pointer to the error number of this thread.
    unsafe { *libc::__errno_location() }
}

#[cfg(test)]
mod tests {
    use std::io::{Write, pipe};
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn a_full_pipe_accepts_no_text() {
        let (_reader, mut writer) = pipe().unwrap();
        assert!(accepts_text(writer.as_raw_fd()));
        // SAFETY: the pipe is open, and the call changes only its flags.
        unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        while writer.write(&[b'.'; 4096]).is_ok() {}
        assert!(!accepts_text(writer.as_raw_fd()));
    }
}
