//! A session with a debugger.
//!
//! The session is a state machine without any input or output of its own. Its caller passes
//! received bytes and events of the VM to it, sends [`Session::output`], and carries out each
//! [`Request`]. The guest is accessed only while it is stopped.

mod answers;
mod monitor;
mod resumption;
mod traps;

use std::collections::BTreeMap;

use crate::breakpoints::Breakpoints;
use crate::command::Command;
use crate::packet::{Incoming, Received, packet};
use crate::stopped_guest::{RegisterCache, StoppedGuest};
use crate::{Architecture, Guest, HardwareBreakpoint, ProtocolError};

use resumption::MaskedStep;
use traps::Reason;

/// The size of the output from which on no more commands are processed. A debugger waits for the
/// reply to each command, so this limits only a faulty one.
const MAX_WAITING_OUTPUT: usize = 256 << 10;

/// The number of the signal for an interrupt by the user (`SIGINT`).
const INTERRUPTED: u8 = 2;

/// The number of the signal for breakpoints and steps (`SIGTRAP`).
const TRAPPED: u8 = 5;

/// The number of the signal for a crash (`SIGABRT`).
const CRASHED: u8 = 6;

/// The number of the signal for the forced end of a program (`SIGKILL`).
const KILLED: u8 = 9;

/// A request to the VMM.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    /// Let the guest continue. The contents are the vCPUs that run. All others remain stopped.
    Run {
        /// The vCPUs, in ascending order.
        vcpus: Vec<VcpuRun>,
        /// The breakpoints and watchpoints for each of these vCPUs.
        hardware: Vec<HardwareBreakpoint>,
    },
    /// Stop the guest, and report this to the session.
    Pause,
    /// End the session, and let the guest continue without a debugger.
    Detach,
    /// End the session and the VM.
    Kill,
}

/// The next run of a vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VcpuRun {
    /// The index of the vCPU.
    pub vcpu: usize,
    /// How far it runs.
    pub motion: Motion,
    /// An exception that the guest has caused, and that must be returned to it.
    pub exception: Option<Exception>,
}

/// How far a vCPU runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Motion {
    /// Until the next breakpoint.
    Continue,
    /// One instruction.
    Step,
}

/// A debug exception of an x86-64 guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exception {
    /// `#BP`, from the instruction `int3`.
    Breakpoint,
    /// `#DB`, with these bits of DR6.
    Debug(u64),
}

/// The reason why the guest has stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    /// A vCPU has reached a trap.
    Trap,
    /// The session or somebody else has paused the VM.
    Pause,
    /// The kernel of the guest has crashed.
    Panic,
    /// The guest has rebooted, and is at its first instruction.
    Reboot,
}

/// A debug exit of a vCPU, as KVM reports it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Trap {
    /// An exit on x86-64.
    X86_64 {
        /// The number of the exception.
        exception: u32,
        /// The value of DR6.
        dr6: u64,
    },
    /// An exit on aarch64.
    Aarch64 {
        /// The syndrome (`ESR_EL2`).
        syndrome: u32,
        /// The accessed address, for a watchpoint.
        address: u64,
    },
}

/// The end of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exit {
    /// The guest has stopped the VM.
    PoweredOff,
    /// The kernel of the guest has crashed.
    Crashed,
    /// The VM was killed, or has failed.
    Killed,
}

/// The state of the guest, as the debugger sees it.
#[derive(Debug)]
enum State {
    /// All vCPUs are stopped.
    Stopped,
    /// The guest runs, with these motions of its vCPUs.
    Running(Vec<(usize, Motion)>),
    /// The session has ended.
    Ended,
}

/// Whether packets are acknowledged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Acknowledgement {
    /// Each packet is acknowledged.
    Required,
    /// The connection is reliable, and the debugger has turned the acknowledgements off.
    Off,
}

/// The optional features that the debugger has announced.
#[derive(Debug, Default)]
struct DebuggerFeatures {
    /// It understands the reason `swbreak`.
    software_breakpoints: bool,
    /// It understands the reason `hwbreak`.
    hardware_breakpoints: bool,
    /// It understands errors with a message.
    error_messages: bool,
}

/// The meaning of an address of a debugger.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Addressing {
    /// A virtual address.
    Virtual,
    /// A physical address.
    Physical,
}

/// A session with a debugger.
#[derive(Debug)]
pub struct Session {
    /// The architecture of the guest.
    architecture: Architecture,
    /// The state.
    state: State,
    /// Received bytes.
    incoming: Incoming,
    /// Bytes for the debugger.
    output: Vec<u8>,
    /// Whether packets are acknowledged.
    acknowledgement: Acknowledgement,
    /// The features of the debugger.
    features: DebuggerFeatures,
    /// The last packet, in case the debugger asks for it again.
    last_packet: Vec<u8>,
    /// The body of the last report of a stop.
    last_stop: Vec<u8>,
    /// The vCPU for registers and memory.
    selected: usize,
    /// The meaning of the addresses in memory commands.
    addressing: Addressing,
    /// The breakpoints.
    breakpoints: Breakpoints,
    /// The registers that have been read since the last stop.
    registers: RegisterCache,
    /// Watchpoints that vCPUs have hit while the session reported another stop.
    unreported: BTreeMap<usize, Reason>,
    /// The exceptions to return to the guest when it continues.
    exceptions: BTreeMap<usize, Exception>,
    /// The vCPUs whose interrupts are masked for a step.
    interrupt_masks: BTreeMap<usize, MaskedStep>,
}

impl Session {
    /// Starts a session with a stopped guest.
    pub fn new(guest: &mut dyn Guest) -> Self {
        let mut session = Self {
            architecture: guest.architecture(),
            state: State::Stopped,
            incoming: Incoming::default(),
            output: Vec::new(),
            acknowledgement: Acknowledgement::Required,
            features: DebuggerFeatures::default(),
            last_packet: Vec::new(),
            last_stop: Vec::new(),
            selected: 0,
            addressing: Addressing::Virtual,
            breakpoints: Breakpoints::default(),
            registers: RegisterCache::new(),
            unreported: BTreeMap::new(),
            exceptions: BTreeMap::new(),
            interrupt_masks: BTreeMap::new(),
        };
        session.last_stop = session.stop_report(guest, TRAPPED, None);
        session
    }

    /// Returns whether the debugger has let the guest run.
    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running(_))
    }

    /// Returns whether the session accepts more input now. Otherwise, the debugger first has to
    /// read the output.
    #[must_use]
    pub fn accepts_input(&self) -> bool {
        self.output.len() < MAX_WAITING_OUTPUT
    }

    /// Returns the bytes to send to the debugger.
    #[must_use]
    pub fn output(&self) -> &[u8] {
        &self.output
    }

    /// Removes sent bytes from the output.
    pub fn sent(&mut self, count: usize) {
        self.output.drain(..count.min(self.output.len()));
    }

    /// Adds received bytes. [`Self::next_request`] processes them.
    pub fn receive(&mut self, bytes: &[u8]) {
        self.incoming.push(bytes);
    }

    /// Processes the received bytes up to the next request to the VMM. Returns `None` when all
    /// complete commands have been processed.
    ///
    /// # Errors
    ///
    /// Fails if the debugger violates the protocol in a way that makes the connection unusable.
    pub fn next_request(
        &mut self,
        guest: &mut dyn Guest,
    ) -> Result<Option<Request>, ProtocolError> {
        while !matches!(self.state, State::Ended) && self.accepts_input() {
            let Some(received) = self.incoming.next()? else {
                break;
            };
            let request = match received {
                Received::Packet(body) => {
                    self.acknowledge(b"+");
                    self.execute(Command::parse(&body), guest)
                }
                Received::Damaged => {
                    self.acknowledge(b"-");
                    None
                }
                Received::Repeat => {
                    self.output.extend_from_slice(&self.last_packet);
                    None
                }
                Received::Interrupt => self.is_running().then_some(Request::Pause),
            };
            if request.is_some() {
                return Ok(request);
            }
        }
        Ok(None)
    }

    /// Reports the end of the VM to the debugger, and ends the session.
    pub fn exited(&mut self, exit: Exit) {
        if self.is_running() {
            let report = match exit {
                Exit::PoweredOff => "W00".to_owned(),
                Exit::Crashed => format!("X{CRASHED:02x}"),
                Exit::Killed => format!("X{KILLED:02x}"),
            };
            self.send(report.as_bytes());
        }
        self.state = State::Ended;
    }

    /// Ends the session while the guest is stopped, and removes the breakpoints from its memory.
    /// `unused` is a request of the session that the caller has not carried out.
    ///
    /// Returns the exceptions that vCPUs have caused for themselves and not received yet. The
    /// caller must return them to the guest, because the guest does not cause them again: `#DB`
    /// often follows the instruction that causes it. `#BP` is not among them, because the vCPU
    /// executes its `int3` again.
    #[must_use]
    pub fn detach(
        &mut self,
        guest: &mut dyn Guest,
        unused: Option<Request>,
    ) -> BTreeMap<usize, Exception> {
        if let Some(Request::Run { vcpus, .. }) = unused {
            let exceptions = vcpus
                .iter()
                .filter_map(|run| Some((run.vcpu, run.exception?)));
            self.exceptions.extend(exceptions);
        }
        // The session has inserted the breakpoints if it wanted to continue. This stop removes
        // them, and drops each `#BP`.
        let _ = self.stopped(guest, Stop::Pause, &[]);
        self.state = State::Ended;
        std::mem::take(&mut self.exceptions)
    }

    /// Returns the guest with the cache of its registers.
    fn stopped_guest<'guest>(
        registers: &'guest mut RegisterCache,
        guest: &'guest mut dyn Guest,
    ) -> StoppedGuest<'guest> {
        StoppedGuest::new(guest, registers)
    }

    /// Sends an acknowledgement, unless they are off.
    fn acknowledge(&mut self, reply: &[u8]) {
        if self.acknowledgement == Acknowledgement::Required {
            self.output.extend_from_slice(reply);
        }
    }

    /// Sends a packet.
    fn send(&mut self, body: &[u8]) {
        self.last_packet = packet(body);
        self.output.extend_from_slice(&self.last_packet);
    }
}

#[cfg(test)]
mod tests;
