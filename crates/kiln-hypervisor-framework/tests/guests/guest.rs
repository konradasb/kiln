//! A minimal guest, and the devices and pieces of code that the tests share.

use std::mem;
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use kiln_hypervisor::{
    DeviceAccess, GicAddresses, Hypervisor, RegisterId, Vcpu, VcpuInterrupter, VcpuStart, VcpuStop,
    Vm,
};
use kiln_hypervisor_framework::HypervisorFramework;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

/// The start of RAM, which contains the code of the first vCPU.
pub(crate) const RAM: u64 = 0x1_0000_0000;

/// The exception vectors, which are part of RAM.
pub(crate) const VECTORS: u64 = RAM + 0x8000;

/// An address without memory. All tests use it as a device.
pub(crate) const DEVICE: u64 = 0x2000_0000;

/// The addresses of the interrupt controller.
pub(crate) const ADDRESSES: GicAddresses = GicAddresses {
    distributor: GuestAddress::new(0x0800_0000),
    redistributors: GuestAddress::new(0x1000_0000),
    message_controller: GuestAddress::new(0x0808_0000),
};

/// The time after which a test ends the process. No VM can therefore outlive its test.
const TIME_LIMIT_SECONDS: u32 = 30;

/// The maximum time until a guest has made an expected access.
const ACCESS_TIMEOUT: Duration = Duration::from_secs(10);

/// Defines functions that return the machine code of assembly instructions. The code must not
/// depend on its address.
macro_rules! guest_code {
    ($($(#[$attribute:meta])* fn $name:ident() { $($line:literal)* })*) => {$(
        std::arch::global_asm!(
            ".p2align 2",
            concat!(".globl _guest_", stringify!($name)),
            concat!("_guest_", stringify!($name), ":"),
            $($line,)*
            concat!(".globl _guest_", stringify!($name), "_end"),
            concat!("_guest_", stringify!($name), "_end:"),
        );

        $(#[$attribute])*
        pub(crate) fn $name() -> &'static [u8] {
            unsafe extern "C" {
                #[link_name = concat!("guest_", stringify!($name))]
                static START: u8;
                #[link_name = concat!("guest_", stringify!($name), "_end")]
                static END: u8;
            }
            let (start, end) = (&raw const START, &raw const END);
            // SAFETY: both symbols are part of the same piece of code, which is readable and never
            // changes.
            unsafe { std::slice::from_raw_parts(start, end.offset_from_unsigned(start)) }
        }
    )*};
}
pub(crate) use guest_code;

guest_code! {
    /// Powers the machine off.
    fn power_off() {
        "mov x0, #0x84000000"
        "add x0, x0, #8"
        "hvc #0"
    }

    /// An exception vector that reports the exception to the device, and continues after the
    /// instruction that caused it.
    fn report_exception() {
        "mov x28, #0x20000000"
        "mrs x29, esr_el1"
        "str x29, [x28, #0x100]"
        "mrs x29, far_el1"
        "str x29, [x28, #0x108]"
        "mrs x29, elr_el1"
        "add x29, x29, #4"
        "msr elr_el1, x29"
        "eret"
    }
}

/// A device access of a guest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Access {
    /// A read of this number of bytes.
    Read(u64, usize),
    /// A write of these bytes.
    Write(u64, Vec<u8>),
}

/// Returns a write of 64 bits.
pub(crate) fn write(address: u64, value: u64) -> Access {
    Access::Write(address, value.to_le_bytes().to_vec())
}

/// Returns the accesses with which `report_exception` reports an exception.
pub(crate) fn exception(syndrome: u64, address: u64) -> [Access; 2] {
    [
        write(DEVICE + 0x100, syndrome),
        write(DEVICE + 0x108, address),
    ]
}

/// Devices that record each access. They return bytes from 0x80 for reads.
#[derive(Default)]
pub(crate) struct Recorder {
    accesses: Mutex<Vec<Access>>,
    /// Signals each new access.
    added: Condvar,
}

impl DeviceAccess for Recorder {
    fn read_port(&self, _port: u16, _data: &mut [u8]) {
        unreachable!("aarch64 has no ports");
    }

    fn write_port(&self, _port: u16, _data: &[u8]) {
        unreachable!("aarch64 has no ports");
    }

    fn read_memory(&self, address: GuestAddress, data: &mut [u8]) {
        let access = Access::Read(address.as_u64(), data.len());
        self.record(access);
        for (byte, value) in data.iter_mut().zip(0x80..) {
            *byte = value;
        }
    }

    fn write_memory(&self, address: GuestAddress, data: &[u8]) {
        let access = Access::Write(address.as_u64(), data.to_vec());
        self.record(access);
    }

    fn end_interrupt(&self, _vector: u8) {}
}

impl Recorder {
    /// Adds an access.
    fn record(&self, access: Access) {
        self.accesses.lock().unwrap().push(access);
        self.added.notify_all();
    }

    /// Waits until the guest has made this many accesses. After a timeout, the test fails when it
    /// compares the accesses.
    pub(crate) fn wait_for(&self, count: usize) {
        let accesses = self.accesses.lock().unwrap();
        let is_missing = |accesses: &mut Vec<Access>| accesses.len() < count;
        let _ = self
            .added
            .wait_timeout_while(accesses, ACCESS_TIMEOUT, is_missing)
            .unwrap();
    }

    /// Returns the accesses.
    pub(crate) fn into_accesses(self) -> Vec<Access> {
        self.accesses.into_inner().unwrap()
    }

    /// Removes the accesses, and returns them.
    fn take_accesses(&self) -> Vec<Access> {
        mem::take(&mut self.accesses.lock().unwrap())
    }
}

/// A VM with 1 MiB of RAM, and one vCPU at the start of the code.
pub(crate) struct Guest {
    pub(crate) vcpu: Option<Box<dyn Vcpu>>,
    pub(crate) vm: Arc<dyn Vm>,
    pub(crate) memory: GuestMemory,
    /// A process has one VM at most, so the tests run one after the other. The field is the last
    /// one, because fields are dropped in order.
    pub(crate) turn: MutexGuard<'static, ()>,
}

impl Guest {
    /// Creates a guest that is ready to run.
    pub(crate) fn new(code: &[&[u8]]) -> Self {
        let guest = Self::without_interrupt_controller(code);
        guest.start_interrupt_controller();
        guest
    }

    /// Creates a guest that can have more vCPUs.
    pub(crate) fn without_interrupt_controller(code: &[&[u8]]) -> Self {
        Self::with_backing(Backing::Private, code)
    }

    /// Creates a guest whose memory has this source.
    pub(crate) fn with_backing(backing: Backing, code: &[&[u8]]) -> Self {
        static TURN: Mutex<()> = Mutex::new(());
        let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the call has no requirements. The signal ends the process.
        unsafe { libc::alarm(TIME_LIMIT_SECONDS) };
        let ram = RamRange {
            start: GuestAddress::new(RAM),
            size: ByteSize::from_mib(1),
        };
        let memory = GuestMemory::new(&[ram], backing).unwrap();
        let hypervisor = HypervisorFramework::open().unwrap();
        let vm: Arc<dyn Vm> = hypervisor.create_vm().unwrap().into();
        vm.add_memory(&memory).unwrap();
        let vcpu = vm.create_vcpu(0).unwrap();
        vcpu.initialise(VcpuStart::Running).unwrap();
        vcpu.set_register(RegisterId::PROGRAM_COUNTER, RAM).unwrap();
        vcpu.set_register(RegisterId::EXCEPTION_VECTORS, VECTORS)
            .unwrap();
        let guest = Self {
            vcpu: Some(vcpu),
            vm,
            memory,
            turn,
        };
        guest.load(RAM, code);
        guest.load(VECTORS + 0x200, &[report_exception()]);
        guest
    }

    /// Starts the interrupt controller.
    pub(crate) fn start_interrupt_controller(&self) {
        self.vm.start_interrupt_controller(&ADDRESSES).unwrap();
    }

    /// Writes code to the guest memory.
    pub(crate) fn load(&self, address: u64, code: &[&[u8]]) {
        let address = GuestAddress::new(address);
        self.memory.write_bytes(address, &code.concat()).unwrap();
    }

    /// Returns the first vCPU.
    pub(crate) fn vcpu(&mut self) -> &mut Box<dyn Vcpu> {
        self.vcpu.as_mut().unwrap()
    }

    /// Runs the vCPU in this thread until the guest powers off, and returns the accesses of the
    /// guest.
    pub(crate) fn run(&mut self) -> Vec<Access> {
        let devices = Recorder::default();
        assert_eq!(self.vcpu().run(&devices).unwrap(), VcpuStop::PowerOff);
        devices.into_accesses()
    }

    /// Runs the first vCPU in a thread of its own.
    pub(crate) fn run_on_thread(&mut self) -> RunningVcpu {
        RunningVcpu::start(self.vcpu.take().unwrap())
    }
}

/// A vCPU in a thread of its own.
pub(crate) struct RunningVcpu {
    /// Interrupts the vCPU.
    pub(crate) interrupter: Box<dyn VcpuInterrupter>,
    /// The devices of the guest.
    devices: Arc<Recorder>,
    /// The thread, which returns the reason for the stop, and the accesses.
    thread: JoinHandle<(VcpuStop, Vec<Access>)>,
}

impl RunningVcpu {
    /// Starts a thread that runs a vCPU once.
    pub(crate) fn start(mut vcpu: Box<dyn Vcpu>) -> Self {
        let (sender, interrupter) = channel();
        let devices = Arc::new(Recorder::default());
        let recorder = devices.clone();
        let thread = thread::spawn(move || {
            sender.send(vcpu.attach_to_thread().unwrap()).unwrap();
            let stop = vcpu.run(&*recorder).unwrap();
            (stop, recorder.take_accesses())
        });
        Self {
            interrupter: interrupter.recv().unwrap(),
            devices,
            thread,
        }
    }

    /// Waits until the guest has made this many accesses.
    pub(crate) fn wait_for(&self, count: usize) {
        self.devices.wait_for(count);
    }

    /// Waits for the end of the run.
    pub(crate) fn join(self) -> (VcpuStop, Vec<Access>) {
        self.thread.join().unwrap()
    }

    /// Interrupts the vCPU after it has had time to enter the guest, and waits for its stop.
    pub(crate) fn interrupt(self) -> (VcpuStop, Vec<Access>) {
        thread::sleep(Duration::from_millis(20));
        self.interrupter.interrupt().unwrap();
        self.join()
    }
}
