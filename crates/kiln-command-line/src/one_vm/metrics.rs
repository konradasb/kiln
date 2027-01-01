//! The metrics of a VM in the Prometheus text format. `docs/metrics.md` documents each metric, and
//! a test checks that it is complete.

mod device_metrics;
mod hypervisor_metrics;

use std::time::Duration;

use kiln_api::{StopReason, VmState};
use kiln_metrics::Exposition;
use kiln_thread::processor_time_of_process;
use kiln_units::ByteSize;
use kiln_vmm::{BalloonState, Vm, VmActivity};

use super::documents::{reason_document, state_document};
use super::operation_counts::{OperationCount, OperationCounts, counts_at_panics};
use crate::state_metrics::write_state;

/// The measurements of a VM.
#[derive(Debug)]
struct Numbers<'vm> {
    /// The name.
    name: &'vm str,
    /// The state.
    state: VmState,
    /// The reason for the stop, if the VM has stopped.
    stop_reason: Option<StopReason>,
    /// The number of reboots of the guest within this process.
    reboot_count: u64,
    /// The number of panics of the guest kernel within this process.
    panic_count: u64,
    /// The results of snapshots, forks and migrations.
    operations: &'vm OperationCounts,
    /// The results of the crash dumps or snapshots at panics, if the spec requires them.
    panic_operations: Vec<OperationCount>,
    /// The number of vCPUs.
    vcpu_count: u32,
    /// The size of the guest memory.
    memory_size: ByteSize,
    /// The CPU time of all threads of the process.
    process_time: Option<Duration>,
    /// The counters of the devices and vCPUs.
    activity: VmActivity,
    /// The sizes of the disks, by their IDs.
    disk_sizes: Vec<(&'vm str, ByteSize)>,
    /// The balloon, if there is one.
    balloon: Option<BalloonState>,
}

/// Returns the metrics of a VM as a document. If the VM has a balloon and is running, the guest is
/// asked for its memory statistics.
pub(super) fn document(vm: &Vm, operations: &OperationCounts) -> String {
    let numbers = Numbers {
        name: vm.name(),
        state: state_document(vm.state()),
        stop_reason: vm.stop_cause().map(|stop| reason_document(stop.reason)),
        reboot_count: vm.reboot_count(),
        panic_count: vm.panic_count(),
        operations,
        panic_operations: counts_at_panics(&vm.spec().lifecycle, vm.panic_saves()),
        vcpu_count: vm.vcpu_count(),
        memory_size: vm.memory_size(),
        process_time: processor_time_of_process(),
        activity: vm.activity(),
        disk_sizes: vm.disk_sizes().collect(),
        balloon: vm.balloon_state().ok(),
    };
    numbers.to_text()
}

impl Numbers<'_> {
    /// Writes all metrics.
    fn to_text(&self) -> String {
        let mut document = Exposition::default();
        self.write_vm(&mut document);
        self.write_processor_times(&mut document);
        self.write_hypervisor_events(&mut document);
        self.write_halts(&mut document);
        self.write_disks(&mut document);
        self.write_pmem(&mut document);
        self.write_networks(&mut document);
        self.write_shares(&mut document);
        self.write_vsock(&mut document);
        self.write_balloon(&mut document);
        document.into_text()
    }

    /// Writes the metrics that every VM has.
    fn write_vm(&self, document: &mut Exposition) {
        let vm = ("vm", self.name);
        let version = env!("CARGO_PKG_VERSION");
        document
            .gauge(
                "kiln_vm_info",
                "Always 1, with the version of Kiln as a label.",
            )
            .sample(&[vm, ("version", version)], 1);
        write_state(document, self.name, self.state, self.stop_reason);
        document
            .counter("kiln_vm_reboots_total", "Reboots of the guest.")
            .sample(&[vm], self.reboot_count);
        document
            .counter("kiln_vm_panics_total", "Panics of the guest kernel.")
            .sample(&[vm], self.panic_count);
        let mut operations = document.counter(
            "kiln_vm_operations_total",
            "Snapshots, forks and migrations of the VM, and crash dumps and snapshots at a panic.",
        );
        let at_panics = self.panic_operations.iter().copied();
        for (operation, result, count) in self.operations.all().chain(at_panics) {
            let labels = [
                vm,
                ("operation", &operation.to_string()),
                ("result", &result.to_string()),
            ];
            operations.sample(&labels, count);
        }
        document
            .gauge("kiln_vm_vcpus", "Number of vCPUs.")
            .sample(&[vm], u64::from(self.vcpu_count));
        document
            .gauge("kiln_vm_memory_bytes", "Memory size of the guest.")
            .sample(&[vm], self.memory_size);
    }

    /// Writes the CPU times.
    fn write_processor_times(&self, document: &mut Exposition) {
        let vm = ("vm", self.name);
        if let Some(time) = self.process_time {
            document
                .counter(
                    "kiln_vm_cpu_seconds_total",
                    "CPU time of all threads of the VM process.",
                )
                .sample(&[vm], time);
        }
        let mut vcpus = document.counter(
            "kiln_vcpu_cpu_seconds_total",
            "CPU time of a vCPU thread, mostly in the guest.",
        );
        for (index, vcpu) in self.activity.vcpus.iter().enumerate() {
            if let Some(time) = vcpu.time {
                vcpus.sample(&[vm, ("vcpu", &index.to_string())], time);
            }
        }
    }
}

#[cfg(test)]
mod tests;
