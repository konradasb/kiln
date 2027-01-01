//! The sleep of the Mac: its length, and a file that becomes readable at the end of a sleep.
//!
//! The kernel sends a message to a registered port when the wall clock of the Mac jumps, and also
//! when the Mac wakes up. A registration ends with its first message. The sandbox profile of a VM
//! permits it, because it needs no service of the system, only the kernel. Until a message arrives,
//! the alarm causes no work.
//!
//! A message means only that there may have been a sleep. [`time_asleep`] gives the length of it.
#![expect(unsafe_code, reason = "no safe library provides these functions")]

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::ptr;
use std::time::Duration;

use kiln_fork::port_channel::{ReceiveRight, SendRight};
use libc::{
    EV_ADD, EVFILT_MACHPORT, KEVENT_FLAG_IMMEDIATE, kern_return_t, kevent64_s, mach_port_t,
};
use rustix::event::kqueue::kqueue;
use rustix::io::{FdFlags, fcntl_setfd};

use super::alarm::{time_awake, time_since_boot};

/// `HOST_NOTIFY_CALENDAR_CHANGE`
const CLOCK_CHANGE: i32 = 0;

/// `MACH_RCV_MSG | MACH_RCV_TIMEOUT`
const RECEIVE_WITH_TIMEOUT: i32 = 0x2 | 0x100;

/// `MACH_RCV_TIMED_OUT`
const TIMED_OUT: kern_return_t = 0x1000_4003;

/// The number of readings of the two clocks for one result.
const READINGS: usize = 3;

/// A message without content, as the kernel sends it: `mach_msg_header_t`, and room for the longest
/// trailer.
#[repr(C)]
struct Message {
    /// The header.
    header: [u32; 6],
    /// The information that the kernel adds to a received message.
    trailer: [u32; 32],
}

// SAFETY: these are the declarations in `mach/mach_init.h`, `mach/mach_host.h` and
// `mach/message.h`.
unsafe extern "C" {
    /// Returns a new right to send to the port of the host.
    safe fn mach_host_self() -> mach_port_t;

    fn host_request_notification(host: mach_port_t, kind: i32, port: mach_port_t) -> kern_return_t;

    fn mach_msg(
        message: *mut Message,
        options: i32,
        send_size: u32,
        receive_limit: u32,
        receive_name: mach_port_t,
        timeout_ms: u32,
        notify: mach_port_t,
    ) -> kern_return_t;
}

/// Returns the total time during which the Mac has slept since its boot.
pub(crate) fn time_asleep() -> Duration {
    // The time between the two readings makes a result too small, and never too large.
    let readings = (0..READINGS).map(|_| time_since_boot().saturating_sub(time_awake()));
    readings.max().unwrap_or_default()
}

/// A file that is readable after the Mac has woken up, until a call of [`Self::take`].
#[derive(Debug)]
pub(crate) struct WakeAlarm {
    /// A kernel queue that watches the port, because a port is not a file.
    queue: OwnedFd,
    /// The port for the messages of the kernel.
    port: ReceiveRight,
}

impl WakeAlarm {
    /// Creates an alarm. The result is `None` only on systems without this alarm.
    ///
    /// # Errors
    ///
    /// Fails if the host lacks a resource, or refuses the registration.
    pub(crate) fn new() -> io::Result<Option<Self>> {
        let alarm = Self {
            queue: kqueue()?,
            port: ReceiveRight::new()?,
        };
        fcntl_setfd(&alarm.queue, FdFlags::CLOEXEC)?;
        alarm.watch_port()?;
        alarm.register()?;
        Ok(Some(alarm))
    }

    /// Resets the alarm, and returns whether it was readable.
    ///
    /// The Mac can sleep again before this method has renewed the registration. The caller must
    /// therefore call [`time_asleep`] after this method.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses a new registration. The alarm is of no more use then.
    pub(crate) fn take(&self) -> io::Result<bool> {
        let has_arrived = self.take_message()?;
        if has_arrived {
            self.register()?;
        }
        Ok(has_arrived)
    }

    /// Takes a message from the port, and returns whether there was one.
    fn take_message(&self) -> io::Result<bool> {
        let mut message = Message {
            header: [0; 6],
            trailer: [0; 32],
        };
        // The size is far below the limit of the type.
        let limit = u32::try_from(size_of::<Message>()).unwrap_or(0);
        // SAFETY: the kernel writes at most `limit` bytes, and discards a larger message. Only the
        // kernel has a right to send to this port, and its message contains no rights.
        let result = unsafe {
            let name = self.port.name();
            mach_msg(&raw mut message, RECEIVE_WITH_TIMEOUT, 0, limit, name, 0, 0)
        };
        if result == TIMED_OUT {
            return Ok(false);
        }
        check("receive a message of the kernel", result)?;
        self.update_queue()?;
        Ok(true)
    }

    /// Returns the event of the port for the queue.
    fn event(&self) -> kevent64_s {
        kevent64_s {
            ident: self.port.name().into(),
            filter: EVFILT_MACHPORT,
            flags: EV_ADD,
            fflags: 0,
            data: 0,
            udata: 0,
            ext: [0; 2],
        }
    }

    /// Lets the queue notice that the port has no more messages. The queue compares its state with
    /// the port only when a program requests its events, and remains readable until then.
    fn update_queue(&self) -> io::Result<()> {
        let (queue, mut event) = (self.queue.as_raw_fd(), self.event());
        let flags = KEVENT_FLAG_IMMEDIATE;
        // SAFETY: the kernel writes at most one event, and reads none.
        let result =
            unsafe { libc::kevent64(queue, ptr::null(), 0, &raw mut event, 1, flags, ptr::null()) };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Makes the queue readable while the port has a message.
    fn watch_port(&self) -> io::Result<()> {
        let port = self.event();
        let (queue, nothing) = (self.queue.as_raw_fd(), ptr::null_mut());
        // SAFETY: the kernel reads one event, which outlives the call, and returns none.
        let result =
            unsafe { libc::kevent64(queue, &raw const port, 1, nothing, 0, 0, ptr::null()) };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Requests the next message. This fails while an earlier request is pending.
    fn register(&self) -> io::Result<()> {
        // SAFETY: the function returned a right to send, which nothing else uses.
        let host = unsafe { SendRight::from_name(mach_host_self()) };
        // SAFETY: this process owns the right to receive from the port. The kernel makes itself a
        // right to send one message.
        let result =
            unsafe { host_request_notification(host.name(), CLOCK_CHANGE, self.port.name()) };
        check("register for the end of a sleep", result)
    }
}

impl AsFd for WakeAlarm {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.queue.as_fd()
    }
}

/// Converts the result of a call.
fn check(action: &str, result: kern_return_t) -> io::Result<()> {
    if result == 0 {
        return Ok(());
    }
    let problem = format!("cannot {action}: Mach error {result:#x}");
    Err(io::Error::other(problem))
}

#[cfg(test)]
mod tests {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    use super::*;

    /// `MACH_SEND_MSG`
    const SEND: i32 = 1;

    /// `MACH_MSG_TYPE_MAKE_SEND_ONCE`: a new right to send one message.
    const MAKE_SEND_ONCE: u32 = 21;

    /// `HOST_CALENDAR_CHANGED_REPLYID`
    const CLOCK_CHANGED: u32 = 950;

    /// Sends the message that the kernel sends when the Mac wakes up. The registration remains.
    fn simulate_end_of_sleep(alarm: &WakeAlarm) {
        let size = 24;
        let mut message = Message {
            header: [MAKE_SEND_ONCE, size, alarm.port.name(), 0, 0, CLOCK_CHANGED],
            trailer: [0; 32],
        };
        // SAFETY: the message has `size` initialised bytes, and this process owns the port.
        let result = unsafe { mach_msg(&raw mut message, SEND, size, 0, 0, 0, 0) };
        check("send a message", result).unwrap();
    }

    fn is_readable(alarm: &WakeAlarm) -> bool {
        let mut files = [PollFd::new(alarm, PollFlags::IN)];
        poll(&mut files, Some(&Timespec::default())).unwrap() == 1
    }

    #[test]
    fn each_end_of_a_sleep_makes_the_file_readable() {
        let alarm = WakeAlarm::new().unwrap().unwrap();
        for _ in 0..3 {
            assert!(!is_readable(&alarm));
            assert!(!alarm.take().unwrap());
            simulate_end_of_sleep(&alarm);
            assert!(is_readable(&alarm));
            // The registration is still pending, so it cannot be renewed here.
            assert!(alarm.take_message().unwrap());
        }
        assert!(!is_readable(&alarm));
    }

    #[test]
    fn the_time_asleep_does_not_advance_while_the_mac_is_awake() {
        let before = time_asleep();
        std::thread::sleep(Duration::from_millis(50));
        assert!(time_asleep().abs_diff(before) < Duration::from_millis(10));
    }
}
