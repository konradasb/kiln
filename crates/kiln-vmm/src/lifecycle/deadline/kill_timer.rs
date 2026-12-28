//! A timer with which the kernel kills this process.
//!
//! No thread of the process has to run for this, so the timer also ends a process whose threads
//! wait for storage or are stopped. A forked process does not inherit the timer.
#![expect(unsafe_code, reason = "timers with signals have no safe interface")]

use std::io;
use std::mem;
use std::ptr;
use std::time::Duration;

use libc::{c_int, itimerspec, sigevent, timespec};

/// Kills this process with `SIGKILL` after some time, unless it is dropped before.
#[derive(Debug)]
pub(super) struct KillTimer {
    /// The ID of the timer, which belongs to the process.
    id: c_int,
}

impl KillTimer {
    /// Starts a timer. Its clock excludes the time during which the host is suspended.
    pub(super) fn start(time: Duration) -> io::Result<Self> {
        // SAFETY: zeros are valid for all fields, which are integers and an unused pointer.
        let mut event: sigevent = unsafe { mem::zeroed() };
        event.sigev_signo = libc::SIGKILL;
        event.sigev_notify = libc::SIGEV_SIGNAL;
        let mut id: c_int = 0;
        // SAFETY: the kernel reads the event and writes the ID, which both outlive the call.
        let result = unsafe {
            libc::syscall(
                libc::SYS_timer_create,
                libc::CLOCK_MONOTONIC,
                &raw const event,
                &raw mut id,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        let timer = Self { id };
        timer.expire_after(time)?;
        Ok(timer)
    }

    /// Sets the time, which must not be zero.
    fn expire_after(&self, time: Duration) -> io::Result<()> {
        let once = itimerspec {
            it_interval: timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: timespec {
                // A longer time than the kernel supports never passes.
                tv_sec: i64::try_from(time.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: time.subsec_nanos().into(),
            },
        };
        // SAFETY: the kernel reads the time, which outlives the call. The previous time is not
        // requested.
        let result = unsafe {
            libc::syscall(
                libc::SYS_timer_settime,
                self.id,
                0,
                &raw const once,
                ptr::null_mut::<itimerspec>(),
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for KillTimer {
    fn drop(&mut self) {
        // SAFETY: the call has no pointers, and no other value has the ID of this timer. It cannot
        // fail, because the timer exists.
        unsafe { libc::syscall(libc::SYS_timer_delete, self.id) };
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;
    use std::{env, thread};

    use super::*;

    /// The environment variable that marks the process to be killed.
    const MARK: &str = "KILN_TEST_IS_KILLED";

    /// The full name of the test that starts itself in another process.
    const NAME: &str = "lifecycle::deadline::kill_timer::tests::\
                        a_timer_kills_the_process_unless_it_is_dropped";

    #[test]
    fn a_timer_kills_the_process_unless_it_is_dropped() {
        if env::var_os(MARK).is_some() {
            drop(KillTimer::start(Duration::from_millis(20)).unwrap());
            thread::sleep(Duration::from_millis(100));
            println!("survived");
            let _timer = KillTimer::start(Duration::from_millis(1)).unwrap();
            thread::sleep(Duration::from_secs(60));
            return;
        }
        let output = Command::new(env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture"])
            .env(MARK, "")
            .output()
            .unwrap();
        assert_eq!(output.status.signal(), Some(libc::SIGKILL));
        let output = String::from_utf8(output.stdout).unwrap();
        assert!(output.contains("survived"), "{output}");
    }
}
