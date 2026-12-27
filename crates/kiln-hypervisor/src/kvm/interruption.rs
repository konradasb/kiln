//! Interruption of a vCPU that runs in another thread.
//!
//! Only a signal causes a thread to leave the guest. A signal that arrives immediately before the
//! thread enters the guest would normally be handled too early, and the guest would continue to
//! run. The signal is therefore blocked in the thread, and KVM unblocks it only while the guest
//! runs. An early signal remains pending, and causes an immediate exit. No signal handler is
//! necessary. See decision 0011.
//!
//! A timer that expires immediately sends the signal. The kernel creates a timer only for a thread
//! of the same process, whereas `tkill` can send signals to every process of the user. A seccomp
//! filter cannot limit `tkill`, because a forked process inherits the filter and has a new process
//! ID. See decision 0212.
#![expect(unsafe_code, reason = "signals for threads have no safe interface")]

use std::io;
use std::mem::{self, MaybeUninit};
use std::os::fd::AsRawFd;
use std::ptr;

use kvm_ioctls::VcpuFd;
use libc::{c_int, itimerspec, sigevent, sigset_t, timespec};
use rustix::thread::gettid;

use crate::HypervisorError;

/// The request `KVM_SET_SIGNAL_MASK`, which `kvm-ioctls` does not support.
const KVM_SET_SIGNAL_MASK: libc::Ioctl = 0x4004_ae8b;

/// The structure `kvm_signal_mask` of KVM, with a signal set in the size of the kernel.
#[repr(C, packed)]
struct SignalMask {
    /// The size of the signal set in bytes.
    length: u32,
    /// The signals that are blocked while the guest runs. Signal 1 is the lowest bit.
    blocked: u64,
}

/// Interrupts the vCPU of one thread. Any thread of the process can use it.
///
/// It has no effect after the thread of the vCPU has ended.
/// A drop cancels an interruption that has not arrived yet, so the interrupter must exist until the
/// vCPU has stopped.
#[derive(Debug)]
pub struct VcpuInterrupter {
    /// The ID of the timer, which belongs to the process.
    timer: c_int,
}

impl VcpuInterrupter {
    /// Creates an interrupter for the current thread, in which the signal must be blocked.
    pub(super) fn of_current_thread() -> Result<Self, HypervisorError> {
        // SAFETY: zeros are valid for all fields, which are integers and an unused pointer.
        let mut event: sigevent = unsafe { mem::zeroed() };
        event.sigev_signo = signal();
        event.sigev_notify = libc::SIGEV_THREAD_ID;
        event.sigev_notify_thread_id = gettid().as_raw_pid();
        let mut timer: c_int = 0;
        // SAFETY: the kernel reads the event and writes the ID, which both outlive the call.
        let result = unsafe {
            libc::syscall(
                libc::SYS_timer_create,
                libc::CLOCK_MONOTONIC,
                &raw const event,
                &raw mut timer,
            )
        };
        if result != 0 {
            return Err(refused("create a timer", io::Error::last_os_error()));
        }
        Ok(Self { timer })
    }

    /// Stops the vCPU. The signal can arrive shortly after this function returns. If the thread is
    /// not in the guest at that time, the next run of the vCPU stops immediately.
    ///
    /// # Errors
    ///
    /// Fails if the kernel rejects the request.
    pub fn interrupt(&self) -> Result<(), HypervisorError> {
        let never = timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // Zero would disarm the timer.
        let immediately = timespec {
            tv_sec: 0,
            tv_nsec: 1,
        };
        let expiry = itimerspec {
            it_interval: never,
            it_value: immediately,
        };
        // SAFETY: the kernel reads the time, which outlives the call. The previous time is not
        // requested.
        let result = unsafe {
            libc::syscall(
                libc::SYS_timer_settime,
                self.timer,
                0,
                &raw const expiry,
                ptr::null_mut::<itimerspec>(),
            )
        };
        if result != 0 {
            return Err(refused("interrupt a vCPU", io::Error::last_os_error()));
        }
        Ok(())
    }
}

impl Drop for VcpuInterrupter {
    fn drop(&mut self) {
        // SAFETY: the call has no pointers, and no other value has the ID of this timer. It cannot
        // fail, because the timer exists.
        unsafe { libc::syscall(libc::SYS_timer_delete, self.timer) };
    }
}

/// Blocks the signal in this thread, except while the vCPU runs the guest.
pub(super) fn allow(vcpu: &VcpuFd) -> Result<(), HypervisorError> {
    let set = signal_set();
    // SAFETY: the set is initialised, and the previous set is not requested.
    let error = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, ptr::null_mut()) };
    if error != 0 {
        let error = io::Error::from_raw_os_error(error);
        return Err(refused("block a signal", error));
    }
    // All other signals remain blocked, so other threads handle the signals for the process.
    let own = 1_u64 << signal().abs_diff(1);
    let mask = SignalMask {
        length: 8,
        blocked: !own,
    };
    // SAFETY: KVM reads the length, and then this number of bytes. `mask` contains all of them.
    let result = unsafe { libc::ioctl(vcpu.as_raw_fd(), KVM_SET_SIGNAL_MASK, &raw const mask) };
    if result != 0 {
        return Err(refused("set a signal mask", io::Error::last_os_error()));
    }
    Ok(())
}

/// Removes the pending signal. Otherwise, the signal would stop the vCPU again. Has no effect if no
/// signal is pending.
pub(super) fn acknowledge() {
    let set = signal_set();
    let no_wait = timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: both pointers refer to initialised values that outlive the call, and no information
    // about the signal is requested. The only possible error is that no signal is pending, which is
    // not a failure.
    unsafe { libc::sigtimedwait(&raw const set, ptr::null_mut(), &raw const no_wait) };
}

/// Returns the signal: the first real-time signal that is available for applications.
fn signal() -> c_int {
    libc::SIGRTMIN()
}

/// Returns a signal set that contains only this signal.
fn signal_set() -> sigset_t {
    // musl initialises only the part of the set that the kernel uses.
    let mut set = MaybeUninit::zeroed();
    // SAFETY: a zeroed set is initialised. The calls cannot fail, because the signal is valid.
    unsafe {
        libc::sigemptyset(set.as_mut_ptr());
        libc::sigaddset(set.as_mut_ptr(), signal());
        set.assume_init()
    }
}

/// Creates the error for a rejected request.
fn refused(action: &'static str, source: io::Error) -> HypervisorError {
    HypervisorError::Refused { action, source }
}
