//! A timer with which the kernel ends this process.
//!
//! No thread of the process has to run for this. The interval timer of the process sends `SIGALRM`,
//! whose default action ends the process. A forked process does not inherit
//! the timer.
#![expect(unsafe_code, reason = "interval timers have no safe interface")]

use std::io;
use std::ptr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use libc::{itimerval, suseconds_t, time_t, timeval};
use nix::sys::signal::{SigSet, Signal};

/// The longest time that the kernel accepts in seconds, about three years.
const MAX_SECONDS: time_t = 100_000_000;

/// The number of the timer that is set. A process has only one interval timer.
static CURRENT: Mutex<u64> = Mutex::new(0);

/// Ends this process with `SIGALRM` after some time, unless it is dropped before. A new timer
/// replaces the previous one.
#[derive(Debug)]
pub(crate) struct KillTimer {
    /// The number of this timer.
    number: u64,
}

impl KillTimer {
    /// Starts a timer.
    pub(crate) fn start(time: Duration) -> io::Result<Self> {
        let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
        accept_alarm()?;
        let seconds = time_t::try_from(time.as_secs()).unwrap_or(MAX_SECONDS);
        // A value of zero would disarm the timer.
        let microseconds = suseconds_t::try_from(time.subsec_micros()).unwrap_or_default();
        set(timeval {
            tv_sec: seconds.min(MAX_SECONDS),
            tv_usec: microseconds.max(1),
        })?;
        *current = current.wrapping_add(1);
        Ok(Self { number: *current })
    }
}

impl Drop for KillTimer {
    fn drop(&mut self) {
        let current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
        if *current == self.number {
            // This call cannot fail, because the time is valid.
            let _ = set(timeval {
                tv_sec: 0,
                tv_usec: 0,
            });
        }
    }
}

/// Lets `SIGALRM` end this process. The program that has started Kiln can have ignored or blocked
/// it, and a process inherits both.
fn accept_alarm() -> io::Result<()> {
    // SAFETY: the default action is not a function.
    if unsafe { libc::signal(libc::SIGALRM, libc::SIG_DFL) } == libc::SIG_ERR {
        return Err(io::Error::last_os_error());
    }
    // One thread that accepts the signal is sufficient.
    Ok(SigSet::from(Signal::SIGALRM).thread_unblock()?)
}

/// Sets the interval timer of the process to expire once.
fn set(time: timeval) -> io::Result<()> {
    let once = itimerval {
        it_interval: timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        it_value: time,
    };
    // SAFETY: the kernel reads the time, which outlives the call. The previous time is not
    // requested.
    if unsafe { libc::setitimer(libc::ITIMER_REAL, &raw const once, ptr::null_mut()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;
    use std::{env, thread};

    use super::*;

    /// The environment variable that marks the process to be ended.
    const MARK: &str = "KILN_TEST_IS_KILLED";

    /// The full name of the test that starts itself in another process.
    const NAME: &str = "macos::kill_timer::tests::only_the_last_timer_ends_the_process";

    #[test]
    fn only_the_last_timer_ends_the_process() {
        if env::var_os(MARK).is_some() {
            let first = KillTimer::start(Duration::from_millis(20)).unwrap();
            let second = KillTimer::start(Duration::from_secs(60)).unwrap();
            thread::sleep(Duration::from_millis(100));
            drop(second);
            // The program that starts Kiln can pass on both states.
            // SAFETY: the action is not a function.
            unsafe { libc::signal(libc::SIGALRM, libc::SIG_IGN) };
            SigSet::from(Signal::SIGALRM).thread_block().unwrap();
            println!("survived");
            let _timer = KillTimer::start(Duration::from_millis(1)).unwrap();
            drop(first);
            thread::sleep(Duration::from_secs(5));
            return;
        }
        let output = Command::new(env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture"])
            .env(MARK, "")
            .output()
            .unwrap();
        assert_eq!(output.status.signal(), Some(libc::SIGALRM));
        let output = String::from_utf8(output.stdout).unwrap();
        assert!(output.contains("survived"), "{output}");
    }
}
