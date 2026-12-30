//! Creation of VMs while signals arrive.
#![cfg(target_os = "linux")]

use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use kiln_hypervisor::Hypervisor;
use kiln_kvm::Kvm;
use libc::{c_int, c_void, siginfo_t};
use vmm_sys_util::signal::{Killable, register_signal_handler};

/// The number of received signals.
static SIGNALS: AtomicU32 = AtomicU32::new(0);

/// Counts a signal.
extern "C" fn count(_signal: c_int, _origin: *mut siginfo_t, _context: *mut c_void) {
    SIGNALS.fetch_add(1, Ordering::Relaxed);
}

/// KVM cancels the creation of a VM if a signal is pending for the thread.
#[test]
#[ignore = "needs a lab host"]
fn vm_creation_is_repeated_after_a_signal() {
    /// The number of created VMs. Without repetition, about 10% of the attempts fail.
    const VM_COUNT: usize = 100;
    register_signal_handler(libc::SIGUSR1, count).unwrap();
    let thread = thread::spawn(|| {
        let kvm = Kvm::open().unwrap();
        // Keep all VMs until the end, because the release of a VM is slow and not affected by
        // signals.
        let vms = (0..VM_COUNT).map(|_| kvm.create_vm().unwrap());
        vms.collect::<Vec<_>>().len()
    });
    while !thread.is_finished() {
        thread.kill(libc::SIGUSR1).unwrap();
        thread::sleep(Duration::from_micros(700));
    }
    println!("{} signals", SIGNALS.load(Ordering::Relaxed));
    assert_eq!(thread.join().unwrap(), VM_COUNT);
}
