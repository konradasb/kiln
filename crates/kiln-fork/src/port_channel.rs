//! A channel for Mach rights from a process to its fork.
//!
//! A right is a reference to an object of the kernel, such as a piece of memory. A Unix socket
//! cannot transfer rights, and a fork inherits none, with one exception: the ports that receive
//! the exceptions of a process. The parent therefore briefly registers a port for an exception that
//! Kiln never causes. The child finds the port there, and uses it to send the right to a port of
//! its own. From then on, the parent can send rights to the child.
//!
//! A sandbox permits all of these calls, because they affect only the process itself.
#![expect(unsafe_code, reason = "no safe library provides these functions")]

mod messages;

use std::io;
use std::time::Duration;

use libc::{kern_return_t, mach_port_t};
use messages::{receive, send};

/// The maximum number of rights in a message.
pub const MAX_RIGHTS: usize = messages::MAX_RIGHTS;

/// The time limit for a message to the peer, and for the first message of a new child.
const PATIENCE: Duration = Duration::from_secs(10);

/// `MACH_PORT_RIGHT_SEND`
const SEND: u32 = 0;

/// `MACH_PORT_RIGHT_RECEIVE`
const RECEIVE: u32 = 1;

/// `MACH_MSG_TYPE_MAKE_SEND`: a new right to send, made from the right to receive.
const MAKE_SEND: u32 = 20;

/// `EXC_MASK_GUARD`: the misuse of a guarded file descriptor or port, which Kiln has none of.
const UNUSED_EXCEPTION: u32 = 1 << 12;

/// `EXCEPTION_DEFAULT`
const DEFAULT_BEHAVIOUR: i32 = 1;

/// `THREAD_STATE_NONE` of arm64.
const NO_THREAD_STATE: i32 = 5;

/// `EXC_TYPES_COUNT`: the maximum number of entries in a list of exception ports.
const EXCEPTION_COUNT: usize = 32;

// SAFETY: these are the declarations in `mach/mach_init.h`, `mach/mach_port.h` and `mach/task.h`.
unsafe extern "C" {
    static mach_task_self_: mach_port_t;

    fn mach_port_allocate(task: mach_port_t, right: u32, name: *mut mach_port_t) -> kern_return_t;

    fn mach_port_insert_right(
        task: mach_port_t,
        name: mach_port_t,
        right: mach_port_t,
        kind: u32,
    ) -> kern_return_t;

    fn mach_port_mod_refs(
        task: mach_port_t,
        name: mach_port_t,
        right: u32,
        change: i32,
    ) -> kern_return_t;

    fn task_set_exception_ports(
        task: mach_port_t,
        exceptions: u32,
        port: mach_port_t,
        behaviour: i32,
        thread_state: i32,
    ) -> kern_return_t;

    fn task_get_exception_ports(
        task: mach_port_t,
        exceptions: u32,
        masks: *mut u32,
        count: *mut u32,
        ports: *mut mach_port_t,
        behaviours: *mut i32,
        thread_states: *mut i32,
    ) -> kern_return_t;
}

/// Returns the port of this process.
fn this_task() -> mach_port_t {
    // SAFETY: the C library sets the variable before `main` and in a new child, and does not change
    // it otherwise.
    unsafe { mach_task_self_ }
}

/// Converts the result of a call.
fn check(action: &str, result: kern_return_t) -> io::Result<()> {
    if result == 0 {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "cannot {action}: Mach error {result:#x}"
    )))
}

/// A right to send to a port, or to use the object behind it. A drop returns the right.
#[derive(Debug)]
pub struct SendRight(mach_port_t);

impl SendRight {
    /// Takes over a right.
    ///
    /// # Safety
    ///
    /// The caller must own a right to send with this name, and must not use the name afterwards.
    #[must_use]
    pub unsafe fn from_name(name: mach_port_t) -> Self {
        Self(name)
    }

    /// Returns the name of the right in this process. It is valid as long as this value exists.
    #[must_use]
    pub fn name(&self) -> mach_port_t {
        self.0
    }
}

impl Drop for SendRight {
    fn drop(&mut self) {
        // SAFETY: this value owns one right with this name.
        let _ = unsafe { mach_port_mod_refs(this_task(), self.0, SEND, -1) };
    }
}

/// The right to receive from a port. A drop destroys the port.
#[derive(Debug)]
pub struct ReceiveRight(mach_port_t);

impl ReceiveRight {
    /// Creates a port.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of ports.
    pub fn new() -> io::Result<Self> {
        let mut name = 0;
        // SAFETY: the kernel writes one name.
        let result = unsafe { mach_port_allocate(this_task(), RECEIVE, &raw mut name) };
        check("create a port", result)?;
        Ok(Self(name))
    }

    /// Returns the name of the port in this process. It is valid as long as this value exists.
    #[must_use]
    pub fn name(&self) -> mach_port_t {
        self.0
    }

    /// Returns a new right to send to this port.
    fn sender(&self) -> io::Result<SendRight> {
        // SAFETY: this value owns the right to receive. The new right has the same name.
        let result = unsafe { mach_port_insert_right(this_task(), self.0, self.0, MAKE_SEND) };
        check("create a right to send", result)?;
        Ok(SendRight(self.0))
    }
}

impl Drop for ReceiveRight {
    fn drop(&mut self) {
        // SAFETY: this value owns the right to receive.
        let _ = unsafe { mach_port_mod_refs(this_task(), self.0, RECEIVE, -1) };
    }
}

/// Registers a port for the unused exception, or none.
fn register(port: mach_port_t) -> io::Result<()> {
    // SAFETY: the function affects only the handling of an exception that does not occur.
    let result = unsafe {
        task_set_exception_ports(
            this_task(),
            UNUSED_EXCEPTION,
            port,
            DEFAULT_BEHAVIOUR,
            NO_THREAD_STATE,
        )
    };
    check("register a port", result)
}

/// Returns the port that is registered for the unused exception.
fn registered() -> io::Result<SendRight> {
    let mut masks = [0; EXCEPTION_COUNT];
    let mut ports = [0; EXCEPTION_COUNT];
    let mut behaviours = [0; EXCEPTION_COUNT];
    let mut thread_states = [0; EXCEPTION_COUNT];
    let mut count = 0;
    // SAFETY: the kernel writes at most one entry for each kind of exception, and each array has
    // room for all kinds.
    let result = unsafe {
        task_get_exception_ports(
            this_task(),
            UNUSED_EXCEPTION,
            masks.as_mut_ptr(),
            &raw mut count,
            ports.as_mut_ptr(),
            behaviours.as_mut_ptr(),
            thread_states.as_mut_ptr(),
        )
    };
    check("find the port of the parent", result)?;
    let [port, ..] = ports;
    if count == 0 || port == 0 {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(SendRight(port))
}

/// The preparation of a channel, before the fork.
#[derive(Debug)]
pub struct Handover {
    /// The port that the child inherits.
    port: ReceiveRight,
    /// The registered right, which must exist until the fork.
    _registered: SendRight,
}

impl Handover {
    /// Prepares a channel. The next fork of this process inherits its other end. No other thread
    /// may prepare a channel until the call of [`Self::end`].
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses the port.
    pub fn begin() -> io::Result<Self> {
        let port = ReceiveRight::new()?;
        let sender = port.sender()?;
        register(sender.name())?;
        Ok(Self {
            port,
            _registered: sender,
        })
    }

    /// Ends the preparation, after the fork. The child must call [`RightReceiver::connect`], for
    /// which this method does not wait.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses the change.
    pub fn end(self) -> io::Result<RightSender> {
        register(0)?;
        Ok(RightSender {
            port: self.port,
            peer: None,
        })
    }
}

/// The end of a channel that sends rights.
#[derive(Debug)]
pub struct RightSender {
    /// The port to which the child sends the right to its own port.
    port: ReceiveRight,
    /// The right to send to the port of the child, once it has arrived.
    peer: Option<SendRight>,
}

impl RightSender {
    /// Sends rights in one message. The receiver owns them afterwards. The first call waits until
    /// the child is connected.
    ///
    /// # Errors
    ///
    /// Fails if there are more than [`MAX_RIGHTS`], if the receiver has ended, or if the child does
    /// not connect within ten seconds.
    pub fn send(&mut self, rights: Vec<SendRight>) -> io::Result<()> {
        let peer = if let Some(peer) = &self.peer {
            peer
        } else {
            let mut arrived = receive(self.port.0, PATIENCE)?.into_iter();
            let peer = arrived.next().ok_or(io::ErrorKind::InvalidData)?;
            self.peer.insert(peer)
        };
        send(peer.name(), rights, PATIENCE)
    }
}

/// The end of a channel that receives rights.
#[derive(Debug)]
pub struct RightReceiver(ReceiveRight);

impl RightReceiver {
    /// Connects this process to its parent, which has called [`Handover::begin`] before the fork.
    ///
    /// # Errors
    ///
    /// Fails if the parent has not prepared a channel, or if the kernel refuses a port.
    pub fn connect() -> io::Result<Self> {
        let parent = registered()?;
        // The children of this process must not find the port of its parent.
        register(0)?;
        let port = ReceiveRight::new()?;
        send(parent.name(), vec![port.sender()?], PATIENCE)?;
        Ok(Self(port))
    }

    /// Returns the rights of the next message, for which it waits at most for `timeout`.
    ///
    /// # Errors
    ///
    /// Fails if no message arrives in time, or if a message does not consist of rights.
    pub fn receive(&self, timeout: Duration) -> io::Result<Vec<SendRight>> {
        receive(self.0.0, timeout)
    }
}

#[cfg(test)]
mod tests;
