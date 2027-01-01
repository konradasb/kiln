//! The start and the pause of the threads, with vCPUs that only exist in this test. The test is for
//! one architecture, because the registers of a vCPU differ.

use std::io;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;

use kiln_hypervisor::{
    Debugging, DeviceAccess, FloatingPointRegister, RegisterId, StatisticsSource, VcpuInterrupter,
    VcpuRegisters, VcpuStart, VcpuStop,
};

use super::*;

/// A vCPU that stops after a time, and ignores interruptions.
#[derive(Debug)]
struct FakeVcpu {
    /// Receives a message for each run.
    runs: Sender<()>,
    /// The duration of each run.
    run_time: Duration,
    /// Delays the first read of the state until the sender is dropped.
    delay: Mutex<Receiver<()>>,
    /// Whether the hypervisor refuses to create the vCPU.
    is_refused: bool,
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
        if self.is_refused {
            return Err(HypervisorError::Refused {
                action: "create a vCPU",
                source: io::ErrorKind::ResourceBusy.into(),
            });
        }
        Ok(Box::new(NoInterrupter))
    }

    fn run(&mut self, _devices: &dyn DeviceAccess) -> Result<VcpuStop, HypervisorError> {
        // A test that has failed no longer receives messages.
        let _ = self.runs.send(());
        thread::sleep(self.run_time);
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
            run_time: Duration::ZERO,
            delay: Mutex::new(delay),
            is_refused: false,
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

/// Hypervisor.framework creates a vCPU only in its thread.
#[test]
fn a_vcpu_that_cannot_be_created_has_a_clear_error() {
    let vcpu = FakeVcpu {
        runs: channel().0,
        run_time: Duration::ZERO,
        delay: Mutex::new(channel().1),
        is_refused: true,
    };
    let devices = Arc::new(Devices::default());
    let started = PausedVcpus::start(vec![Box::new(vcpu)], &devices, |_| {});
    let error = started.unwrap_err().to_string();
    assert!(
        error.starts_with("cannot prepare vCPU 0: the hypervisor cannot create a vCPU: "),
        "{error}"
    );
}

/// A vCPU that waits for the memory server cannot be interrupted, and the caller has other work.
#[test]
fn the_exclusion_of_a_vcpu_does_not_wait_for_missing_memory() {
    let (run_sender, runs) = channel();
    let (sender, events) = channel();
    let vcpus = [0, 1].map(|_| -> Box<dyn Vcpu> {
        Box::new(FakeVcpu {
            runs: run_sender.clone(),
            run_time: Duration::from_secs(1),
            delay: Mutex::new(channel().1),
            is_refused: false,
        })
    });
    let sender = Mutex::new(sender);
    let listener = move |event: VcpuEvent| {
        // The test has ended if there is no receiver.
        let _ = sender.lock().unwrap().send((event.vcpu_index, event.kind));
    };
    let vcpus = PausedVcpus::start(vcpus.into(), &Arc::new(Devices::default()), listener);
    let mut vcpus = vcpus.unwrap().resume_only(|_| true).unwrap();
    let limit = Duration::from_secs(10);
    for _ in 0..2 {
        runs.recv_timeout(limit).unwrap();
    }
    let progress = vcpus.run_only(|index| index == 0).unwrap();
    assert_eq!(progress, PauseProgress::Waiting);
    // The guest can use the vCPU again before it has paused.
    vcpus.run_only(|_| true).unwrap();
    while !matches!(events.recv_timeout(limit), Ok((1, VcpuEventKind::Excluded))) {}
    vcpus.run_only(|_| true).unwrap();
    // The first vCPU ran only once, because it stopped by itself.
    runs.recv_timeout(limit).unwrap();
}
