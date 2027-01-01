//! Tests of the metrics document without a VM.

use kiln_api::Problem;
use kiln_error_codes::ErrorCode;
use kiln_metrics::{Document, Traffic, merge};
use kiln_vmm::{
    DiskActivity, GuestStatistics, NetworkActivity, PmemActivity, ShareActivity, Statistic,
    StatisticValue, VcpuActivity, VsockActivity,
};

use super::super::operation_counts::{Operation, OperationResult};
use super::*;
use crate::state_metrics::with_response;

/// Returns the activity of a vCPU that has halted three times: for 1 µs, for 3 µs and for 5 s.
fn busy_vcpu() -> VcpuActivity {
    let mut halts = vec![0; 32];
    halts[10] = 1;
    halts[12] = 1;
    halts[31] = 1;
    let statistic = |name: &str, value| Statistic {
        name: name.to_owned(),
        value,
    };
    VcpuActivity {
        time: Some(Duration::from_secs(1)),
        statistics: vec![
            statistic("exits", StatisticValue::Events(9)),
            statistic(
                "halt_wait",
                StatisticValue::Time(Duration::from_micros(5_000_004)),
            ),
            statistic("halt_wait", StatisticValue::Durations(halts)),
        ],
    }
}

/// Returns the measurements of a VM with all devices.
fn numbers(operations: &OperationCounts) -> Numbers<'_> {
    let size = ByteSize::from_mib(1);
    Numbers {
        name: "web",
        state: VmState::Running,
        stop_reason: None,
        reboot_count: 2,
        panic_count: 3,
        operations,
        panic_operations: vec![(Operation::PanicDump, OperationResult::Failed, 1)],
        vcpu_count: 2,
        memory_size: ByteSize::from_mib(256),
        process_time: Some(Duration::from_millis(1500)),
        activity: VmActivity {
            vcpus: vec![busy_vcpu(), VcpuActivity::default()],
            disks: vec![(
                "disk0".to_owned(),
                DiskActivity {
                    read: Traffic { count: 3, size },
                    flushes: 4,
                    failures: 7,
                    invalid_requests: 8,
                    ..DiskActivity::default()
                },
            )],
            pmem: vec![(
                "pmem0".to_owned(),
                PmemActivity {
                    syncs: 9,
                    failures: 1,
                    throttled: Duration::from_millis(500),
                },
            )],
            networks: vec![("network0".to_owned(), NetworkActivity::default())],
            shares: vec![(
                "share0".to_owned(),
                ShareActivity {
                    requests: 5,
                    sent: size,
                    received: ByteSize::from_kib(1),
                    failures: 6,
                    is_server_running: true,
                },
            )],
            vsock: Some(VsockActivity::default()),
        },
        disk_sizes: vec![("disk0", size)],
        balloon: Some(BalloonState {
            target: size,
            size,
            statistics: Some(GuestStatistics {
                total: Some(size),
                free: Some(size),
                available: Some(size),
                file_caches: Some(size),
                swapped_in: Some(size),
                swapped_out: Some(size),
                major_faults: Some(1),
                minor_faults: Some(1),
                out_of_memory_kills: Some(1),
            }),
        }),
    }
}

/// Returns the metric names in a document, in order.
fn names(text: &str) -> Vec<&str> {
    let headers = text.lines().filter_map(|line| line.strip_prefix("# TYPE "));
    headers
        .map(|header| header.split_once(' ').unwrap().0)
        .collect()
}

#[test]
fn the_documented_metrics_are_complete() {
    let page = include_str!("../../../../../docs/metrics.md");
    let rows = page
        .lines()
        .filter_map(|line| line.strip_prefix("| `kiln_"));
    let documented: Vec<_> = rows
        .map(|row| format!("kiln_{}", row.split_once('`').unwrap().0))
        .collect();
    // `kiln metrics` adds its own metric to those of the process.
    assert_eq!(
        names(&with_response(
            "web",
            &numbers(&OperationCounts::default()).to_text()
        )),
        documented
    );
}

/// `kiln metrics` leaves out lines that no Kiln process would write.
#[test]
fn a_document_of_kiln_is_valid() {
    let text = &*numbers(&OperationCounts::default()).to_text();
    let vm = Some("web");
    assert_eq!(merge([Document { text, vm }]), text);
}

#[test]
fn every_measurement_is_in_its_metric() {
    let mut operations = OperationCounts::default();
    let problem = Problem::new(ErrorCode::StateNotAllowed, "the VM has stopped");
    operations.record(Operation::Fork, Some(&problem));
    let text = numbers(&operations).to_text();
    for line in [
        "kiln_vm_state{vm=\"web\",state=\"running\"} 1",
        "kiln_vm_state{vm=\"web\",state=\"paused\"} 0",
        "kiln_vm_stop_reason{vm=\"web\",reason=\"crashed\"} 0",
        "kiln_vm_reboots_total{vm=\"web\"} 2",
        "kiln_vm_panics_total{vm=\"web\"} 3",
        "kiln_vm_operations_total{vm=\"web\",operation=\"fork\",result=\"failed\"} 1",
        "kiln_vm_operations_total{vm=\"web\",operation=\"snapshot\",result=\"completed\"} 0",
        "kiln_vm_operations_total{vm=\"web\",operation=\"panic_dump\",result=\"failed\"} 1",
        "kiln_vm_memory_bytes{vm=\"web\"} 268435456",
        "kiln_vm_cpu_seconds_total{vm=\"web\"} 1.500000000",
        "kiln_vcpu_cpu_seconds_total{vm=\"web\",vcpu=\"0\"} 1.000000000",
        "kiln_vcpu_kvm_events_total{vm=\"web\",vcpu=\"0\",event=\"exits\"} 9",
        "kiln_vcpu_halt_seconds_bucket{vm=\"web\",vcpu=\"0\",phase=\"wait\",le=\"0.000001024\"} 1",
        "kiln_vcpu_halt_seconds_bucket{vm=\"web\",vcpu=\"0\",phase=\"wait\",le=\"0.000004096\"} 2",
        "kiln_vcpu_halt_seconds_bucket{vm=\"web\",vcpu=\"0\",phase=\"wait\",le=\"1.073741824\"} 2",
        "kiln_vcpu_halt_seconds_bucket{vm=\"web\",vcpu=\"0\",phase=\"wait\",le=\"+Inf\"} 3",
        "kiln_vcpu_halt_seconds_sum{vm=\"web\",vcpu=\"0\",phase=\"wait\"} 5.000004000",
        "kiln_disk_operations_total{vm=\"web\",disk=\"disk0\",operation=\"read\"} 3",
        "kiln_disk_operations_total{vm=\"web\",disk=\"disk0\",operation=\"flush\"} 4",
        "kiln_disk_bytes_total{vm=\"web\",disk=\"disk0\",operation=\"read\"} 1048576",
        "kiln_disk_failures_total{vm=\"web\",disk=\"disk0\",cause=\"guest\"} 8",
        "kiln_disk_failures_total{vm=\"web\",disk=\"disk0\",cause=\"host\"} 7",
        "kiln_pmem_syncs_total{vm=\"web\",pmem=\"pmem0\"} 9",
        "kiln_pmem_failures_total{vm=\"web\",pmem=\"pmem0\"} 1",
        "kiln_pmem_throttled_seconds_total{vm=\"web\",pmem=\"pmem0\"} 0.500000000",
        "kiln_share_server_running{vm=\"web\",share=\"share0\"} 1",
        "kiln_share_requests_total{vm=\"web\",share=\"share0\"} 5",
        "kiln_share_bytes_total{vm=\"web\",share=\"share0\",direction=\"receive\"} 1024",
        "kiln_share_bytes_total{vm=\"web\",share=\"share0\",direction=\"send\"} 1048576",
        "kiln_share_failures_total{vm=\"web\",share=\"share0\"} 6",
        "kiln_guest_page_faults_total{vm=\"web\",kind=\"major\"} 1",
    ] {
        assert!(text.lines().any(|actual| actual == line), "{line}\n{text}");
    }
    assert!(!text.contains("vcpu=\"1\""), "{text}");
}

#[test]
fn metrics_of_missing_devices_are_omitted() {
    let operations = OperationCounts::default();
    let numbers = Numbers {
        activity: VmActivity::default(),
        disk_sizes: Vec::new(),
        balloon: None,
        ..numbers(&operations)
    };
    let text = numbers.to_text();
    let expected = [
        "kiln_vm_info",
        "kiln_vm_state",
        "kiln_vm_stop_reason",
        "kiln_vm_reboots_total",
        "kiln_vm_panics_total",
        "kiln_vm_operations_total",
        "kiln_vm_vcpus",
        "kiln_vm_memory_bytes",
        "kiln_vm_cpu_seconds_total",
    ];
    assert_eq!(names(&text), expected);
}
