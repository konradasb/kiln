//! The start of the threads, with vCPUs that only exist in this test. The test is for one
//! architecture, because the registers of a vCPU differ.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;

use kiln_hypervisor::{
    Debugging, DeviceAccess, FloatingPointRegister, RegisterId, StatisticsSource, VcpuInterrupter,
    VcpuRegisters, VcpuStart, VcpuStop,
};

use super::*;

/// A vCPU that stops at once.
#[derive(Debug)]
struct FakeVcpu {
    /// Receives a message for each run.
    runs: Sender<()>,
    /// Delays the first read of the state until the sender is dropped.
    delay: Mutex<Receiver<()>>,
}

/// An interrupter without an effect.
#[derive(Debug)]
struct NoInterrupter;

impl VcpuInterrupter for NoInterrupter {
    fn interrupt(&self) -> Result<(), HypervisorError> {
        Ok(())
    }
}

impl Vcpu for FakeVcpu {
    fn attach_to_thread(&mut self) -> Result<Box<dyn VcpuInterrupter>, HypervisorError> {
        Ok(Box::new(NoInterrupter))
    }

    fn run(&mut self, _devices: &dyn DeviceAccess) -> Result<VcpuStop, HypervisorError> {
        // A test that has failed no longer receives messages.
        let _ = self.runs.send(());
        Ok(VcpuStop::Reset)
    }

    fn state(&self) -> Result<VcpuState, HypervisorError> {
        let invalid = || HypervisorError::InvalidState { part: "test" };
        let delay = self.delay.lock().map_err(|_| invalid())?;
        // This is an error once the sender is dropped.
        let _ = delay.recv();
        serde_json::from_str(r#"{"run_state":"powered-off","registers":[]}"#).map_err(|_| invalid())
    }

    fn set_state(&self, _state: &VcpuState) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn set_availability(&mut self, _: VcpuAvailability) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn clock(&self, _at: &ClockReading) -> Result<VcpuClock, HypervisorError> {
        unreachable!("no test saves a vCPU")
    }

    fn set_clock(&self, _: &VcpuClock, _at: &ClockReading) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn set_debugging(&self, _: Option<&Debugging>) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn statistics(&self) -> Option<Box<dyn StatisticsSource>> {
        None
    }

    fn report_pause(&self) {}
}

impl VcpuRegisters for FakeVcpu {
    fn initialise(&self, _start: VcpuStart) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn register(&self, _: RegisterId) -> Result<u64, HypervisorError> {
        Ok(0)
    }

    fn set_register(&self, _: RegisterId, _value: u64) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn floating_point_register(&self, _: FloatingPointRegister) -> Result<u128, HypervisorError> {
        Ok(0)
    }

    fn set_floating_point_register(
        &self,
        _: FloatingPointRegister,
        _value: u128,
    ) -> Result<(), HypervisorError> {
        Ok(())
    }
}

/// The guest could otherwise start another vCPU before its thread has read the initial state,
/// which a reboot restores.
#[test]
fn the_guest_runs_after_the_other_vcpus_have_read_their_initial_state() {
    let (run_sender, runs) = channel();
    let (mut delays, mut vcpus) = (Vec::new(), Vec::<Box<dyn Vcpu>>::new());
    for _ in 0..2 {
        let (sender, delay) = channel();
        delays.push(sender);
        vcpus.push(Box::new(FakeVcpu {
            runs: run_sender.clone(),
            delay: Mutex::new(delay),
        }));
    }
    let vcpus = PausedVcpus::start(vcpus, &Arc::new(Devices::default()), |_| {}).unwrap();
    // The first vCPU has read its state, and the second one has not.
    let delay_of_second = delays.pop().unwrap();
    drop(delays);
    let resumed = thread::spawn(|| vcpus.resume_only(|index| index == 0).unwrap());
    let early = runs.recv_timeout(Duration::from_millis(100));
    drop(delay_of_second);
    drop(resumed.join().unwrap());
    assert_eq!(early, Err(RecvTimeoutError::Timeout));
    runs.recv_timeout(Duration::from_secs(10)).unwrap();
}
