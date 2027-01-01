//! The metrics that this version of Kiln knows, with their types and descriptions.
//!
//! The documents to merge contain both too, but each comes from a process that a guest may have
//! compromised. One VM must not determine how a monitoring system interprets the samples of all
//! others.
//!
//! The crate `kiln-command-line` writes these metrics. One of its tests merges a document with all
//! of them, and fails if a type or a description here is different.

use super::line::Kind;

/// The names, types and descriptions, in the order of `docs/metrics.md`.
const METRICS: &[(&str, Kind, &str)] = &[
    (
        "kiln_vm_process_responding",
        Kind::Gauge,
        "1 if the VM process has answered kiln metrics, 0 if it exists but has not.",
    ),
    (
        "kiln_vm_info",
        Kind::Gauge,
        "Always 1, with the version of Kiln as a label.",
    ),
    (
        "kiln_vm_state",
        Kind::Gauge,
        "1 for the current state of the VM.",
    ),
    (
        "kiln_vm_stop_reason",
        Kind::Gauge,
        "1 for the reason why the VM has stopped.",
    ),
    (
        "kiln_vm_reboots_total",
        Kind::Counter,
        "Reboots of the guest.",
    ),
    (
        "kiln_vm_panics_total",
        Kind::Counter,
        "Panics of the guest kernel.",
    ),
    (
        "kiln_vm_operations_total",
        Kind::Counter,
        "Snapshots, forks and migrations of the VM, and crash dumps and snapshots at a panic.",
    ),
    ("kiln_vm_vcpus", Kind::Gauge, "Number of vCPUs."),
    (
        "kiln_vm_memory_bytes",
        Kind::Gauge,
        "Memory size of the guest.",
    ),
    (
        "kiln_vm_cpu_seconds_total",
        Kind::Counter,
        "CPU time of all threads of the VM process.",
    ),
    (
        "kiln_vcpu_cpu_seconds_total",
        Kind::Counter,
        "CPU time of a vCPU thread, mostly in the guest.",
    ),
    (
        "kiln_vcpu_kvm_events_total",
        Kind::Counter,
        "Events that KVM has counted for a vCPU, by their name in KVM.",
    ),
    (
        "kiln_vcpu_halt_seconds",
        Kind::Histogram,
        "Time that a halted vCPU has waited for an interrupt, by phase.",
    ),
    ("kiln_disk_size_bytes", Kind::Gauge, "Size of the disk."),
    (
        "kiln_disk_operations_total",
        Kind::Counter,
        "Completed requests of the guest.",
    ),
    (
        "kiln_disk_bytes_total",
        Kind::Counter,
        "Data of the completed requests.",
    ),
    (
        "kiln_disk_failures_total",
        Kind::Counter,
        "Failed requests, by their cause.",
    ),
    (
        "kiln_disk_throttled_seconds_total",
        Kind::Counter,
        "Time during which the rate limits blocked requests.",
    ),
    (
        "kiln_pmem_syncs_total",
        Kind::Counter,
        "Completed syncs of the image for the flushes of the guest.",
    ),
    ("kiln_pmem_failures_total", Kind::Counter, "Failed syncs."),
    (
        "kiln_pmem_throttled_seconds_total",
        Kind::Counter,
        "Time during which the rate limit blocked flushes.",
    ),
    (
        "kiln_network_frames_total",
        Kind::Counter,
        "Frames that the guest received or sent.",
    ),
    (
        "kiln_network_bytes_total",
        Kind::Counter,
        "Data of the received and sent frames.",
    ),
    (
        "kiln_network_lost_frames_total",
        Kind::Counter,
        "Frames dropped because a queue was full or the host rejected them.",
    ),
    (
        "kiln_network_refused_frames_total",
        Kind::Counter,
        "Frames that the egress rules blocked.",
    ),
    (
        "kiln_network_throttled_seconds_total",
        Kind::Counter,
        "Time during which the rate limits blocked frames.",
    ),
    (
        "kiln_share_server_running",
        Kind::Gauge,
        "1 while the file server is usable, otherwise 0.",
    ),
    (
        "kiln_share_requests_total",
        Kind::Counter,
        "Requests of the guest with a reply of the file server.",
    ),
    (
        "kiln_share_bytes_total",
        Kind::Counter,
        "Data of the replies that the guest received and of the requests that it sent.",
    ),
    (
        "kiln_share_failures_total",
        Kind::Counter,
        "Requests that failed because the file server was unusable.",
    ),
    (
        "kiln_vsock_open_connections",
        Kind::Gauge,
        "Open connections.",
    ),
    (
        "kiln_vsock_connections_total",
        Kind::Counter,
        "Connections, by the side that opened them.",
    ),
    (
        "kiln_vsock_bytes_total",
        Kind::Counter,
        "Data that the guest received or sent.",
    ),
    (
        "kiln_balloon_requested_bytes",
        Kind::Gauge,
        "Target size of the balloon.",
    ),
    (
        "kiln_balloon_bytes",
        Kind::Gauge,
        "Current size of the balloon.",
    ),
    (
        "kiln_guest_memory_total_bytes",
        Kind::Gauge,
        "Total memory of the guest's kernel.",
    ),
    (
        "kiln_guest_memory_free_bytes",
        Kind::Gauge,
        "Free memory of the guest.",
    ),
    (
        "kiln_guest_memory_available_bytes",
        Kind::Gauge,
        "Memory available to programs in the guest without swapping.",
    ),
    (
        "kiln_guest_memory_file_caches_bytes",
        Kind::Gauge,
        "Page cache of the guest.",
    ),
    (
        "kiln_guest_swapped_bytes_total",
        Kind::Counter,
        "Data that the guest swapped in or out.",
    ),
    (
        "kiln_guest_page_faults_total",
        Kind::Counter,
        "Page faults in the guest. Major faults required disk I/O.",
    ),
    (
        "kiln_guest_out_of_memory_kills_total",
        Kind::Counter,
        "Processes that the guest's OOM killer has killed.",
    ),
];

/// Returns the type and the description of a metric, or `None` if only another version of Kiln can
/// have it.
pub(super) fn find(name: &str) -> Option<(Kind, &'static str)> {
    let mut metrics = METRICS.iter();
    let (_, kind, description) = metrics.find(|(known, ..)| *known == name)?;
    Some((*kind, description))
}

#[cfg(test)]
mod tests {
    use super::super::line;
    use super::*;

    #[test]
    fn all_documented_metrics_are_known() {
        let page = include_str!("../../../../docs/metrics.md");
        let rows = page.lines().filter_map(|line| line.strip_prefix("| `"));
        let names = rows.filter_map(|row| Some(row.split_once('`')?.0));
        let documented: Vec<_> = names.filter(|name| name.starts_with("kiln_")).collect();
        let known: Vec<_> = METRICS.iter().map(|(name, ..)| *name).collect();
        assert_eq!(known, documented);
    }

    #[test]
    fn the_descriptions_are_valid() {
        for (name, kind, text) in METRICS {
            let description = format!("# HELP {name} {text}");
            assert_eq!(line::description(&description), Some((*name, *text)));
            let type_line = format!("# TYPE {name} {}", kind.name());
            assert_eq!(line::kind(&type_line), Some((*name, *kind)));
            assert_eq!(*kind == Kind::Counter, name.ends_with("_total"), "{name}");
        }
    }
}
