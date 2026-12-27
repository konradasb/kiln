//! A small client of the remote protocol of GDB.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;

use kiln_error_codes::ErrorCode;
use kiln_vmm::{DebuggerClient, Vm};

use crate::confined_vm::{ConfinedVm, PATIENCE};

/// The number of the program counter.
const PROGRAM_COUNTER: usize = if cfg!(target_arch = "x86_64") { 16 } else { 32 };

/// The number of the register with the first argument of a function.
pub(super) const FIRST_ARGUMENT: usize = if cfg!(target_arch = "x86_64") { 5 } else { 0 };

/// The bytes before the first packet.
const GREETING: &str = "greeting";

/// An attached debugger.
pub(super) struct GdbClient(UnixStream);

impl GdbClient {
    /// Attaches a debugger to the VM, which is then paused.
    #[track_caller]
    pub(super) fn attach(vm: &ConfinedVm) -> Self {
        Self::try_attach(vm).unwrap()
    }

    /// Like [`Self::attach`], or returns the error code.
    pub(super) fn try_attach(vm: &ConfinedVm) -> Result<Self, ErrorCode> {
        let (mut debugger, stream) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        debugger.set_read_timeout(Some(PATIENCE)).unwrap();
        let client = DebuggerClient {
            stream,
            greeting: GREETING.into(),
            input: Vec::new(),
        };
        let attached = vm.call(move |vm: &mut Vm| vm.attach_debugger(client));
        attached.map_err(|error| error.code())?;
        let mut greeting = [0; GREETING.len()];
        debugger.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, GREETING.as_bytes());
        let mut client = Self(debugger);
        let features = client.ask("qSupported:swbreak+;hwbreak+;vContSupported+");
        assert!(features.contains("QStartNoAckMode+"), "{features}");
        client.expect_ok("QStartNoAckMode");
        Ok(client)
    }

    /// Sends a command without waiting for its reply.
    pub(super) fn send(&mut self, body: &str) {
        let sum = body.bytes().fold(0_u8, u8::wrapping_add);
        write!(self.0, "${body}#{sum:02x}").unwrap();
    }

    /// Stops the guest, as Ctrl-C does.
    pub(super) fn interrupt(&mut self) {
        self.0.write_all(&[3]).unwrap();
    }

    /// Receives a packet, or returns `None` at the end of the connection.
    fn receive(&mut self) -> Option<String> {
        let mut body = Vec::new();
        let mut byte = [0];
        // Acknowledgements precede the first packets.
        while byte != *b"$" {
            match self.0.read(&mut byte) {
                Ok(0) => return None,
                Ok(_) => {}
                Err(error) => assert_eq!(error.kind(), ErrorKind::Interrupted, "{error}"),
            }
        }
        loop {
            self.0.read_exact(&mut byte).unwrap();
            if byte == *b"#" {
                break;
            }
            body.push(byte[0]);
        }
        self.0.read_exact(&mut [0; 2]).unwrap();
        Some(String::from_utf8_lossy(&body).into_owned())
    }

    /// Sends a command, and returns the reply.
    #[track_caller]
    pub(super) fn ask(&mut self, body: &str) -> String {
        self.send(body);
        self.receive().unwrap()
    }

    /// Sends a command that must succeed.
    #[track_caller]
    pub(super) fn expect_ok(&mut self, body: &str) {
        assert_eq!(self.ask(body), "OK", "{body}");
    }

    /// Waits for the next stop of the guest, and returns the report.
    #[track_caller]
    pub(super) fn wait_for_stop(&mut self) -> String {
        loop {
            let report = self.receive().unwrap();
            // The session can print a text at any time.
            if !report.starts_with('O') {
                return report;
            }
        }
    }

    /// Continues the guest, and returns the report of its next stop.
    #[track_caller]
    pub(super) fn go_on(&mut self) -> String {
        self.send("vCont;c");
        self.wait_for_stop()
    }

    /// Checks that the session ends with this report, and then the connection.
    #[track_caller]
    pub(super) fn expect_end(&mut self, report: Option<&str>) {
        if let Some(report) = report {
            assert_eq!(self.wait_for_stop(), report);
        }
        assert_eq!(self.receive(), None);
    }

    /// Returns a register of the selected vCPU.
    #[track_caller]
    pub(super) fn register(&mut self, number: usize) -> u64 {
        let digits = self.ask(&format!("p{number:x}"));
        // The value is in the byte order of the guest.
        u64::from_str_radix(&digits, 16).unwrap().swap_bytes()
    }

    /// Returns the program counter of the selected vCPU.
    #[track_caller]
    pub(super) fn program_counter(&mut self) -> u64 {
        self.register(PROGRAM_COUNTER)
    }

    /// Returns 16 bytes of memory as hexadecimal digits.
    #[track_caller]
    pub(super) fn memory(&mut self, address: u64) -> String {
        let bytes = self.ask(&format!("m{address:x},10"));
        assert_eq!(bytes.len(), 32, "{bytes}");
        bytes
    }
}

/// Returns the thread in the report of a stop.
#[track_caller]
pub(super) fn thread_of(report: &str) -> &str {
    let (_, rest) = report.split_once("thread:").unwrap();
    rest.split_once(';').unwrap().0
}
