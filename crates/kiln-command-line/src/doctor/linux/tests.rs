//! Tests with directories that simulate hosts.

use std::path::Path;
use std::{fs, io};

use kiln_confinement::PathRulesSupport;
use kiln_error_codes::ErrorCode;
use kiln_hypervisor::HypervisorError;
use kiln_test_files::TestDirectory;
use kiln_units::ByteSize;
use rustix::io::Errno;

use super::*;
use crate::doctor::failure;
use crate::doctor::finding::Verdict;

/// A directory that is deleted at the end of the test.
struct Directory(TestDirectory);

impl Directory {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let directory = TestDirectory::new(name);
        for (file, content) in files {
            let file = directory.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        Self(directory)
    }
}

fn verdicts(root: &Path) -> Vec<(&'static str, Verdict)> {
    let findings = HostFiles::in_directory(root).check();
    for finding in &findings {
        assert_eq!(
            finding.fix.is_some(),
            finding.verdict != Verdict::Good,
            "{finding:?}"
        );
        assert!(finding.code.is_none(), "{finding:?}");
        let fix = finding.fix.as_deref().unwrap_or_default();
        let temporary = ["sysctl", "modprobe", "setfacl", "tee /sys"];
        assert_eq!(
            finding.permanent_fix.is_some(),
            temporary.iter().any(|command| fix.contains(command)),
            "{finding:?}"
        );
    }
    findings
        .iter()
        .map(|finding| (finding.subject, finding.verdict))
        .collect()
}

#[test]
fn a_complete_host_needs_no_fixes() {
    let directory = Directory::new(
        "good",
        &[
            ("proc/sys/kernel/osrelease", "6.12.1\n"),
            ("dev/net/tun", ""),
            ("dev/vhost-net", ""),
            ("proc/sys/net/ipv4/ip_forward", "1\n"),
            ("proc/sys/vm/nr_hugepages", "8\n"),
            (
                "sys/kernel/mm/transparent_hugepage/enabled",
                "always [madvise] never\n",
            ),
            ("sys/fs/cgroup/cgroup.controllers", "cpu io memory\n"),
            (
                "sys/devices/system/cpu/vulnerabilities/l1tf",
                "Mitigation: PTE Inversion; VMX: conditional cache flushes, SMT vulnerable\n",
            ),
            (
                "sys/devices/system/cpu/vulnerabilities/mds",
                "Not affected\n",
            ),
            ("sys/devices/system/cpu/smt/active", "0\n"),
            ("sys/kernel/mm/ksm/run", "0\n"),
        ],
    );
    for (subject, verdict) in verdicts(&directory.0) {
        assert_eq!(verdict, Verdict::Good, "{subject}");
    }
    let details: Vec<_> = HostFiles::in_directory(&directory.0)
        .check()
        .into_iter()
        .map(|finding| finding.detail)
        .collect();
    for expected in ["Linux 6.12.1", "8 reserved; transparent: madvise"] {
        assert!(
            details.iter().any(|detail| detail == expected),
            "{details:?}"
        );
    }
}

#[test]
fn every_missing_feature_has_a_fix() {
    let directory = Directory::new(
        "bare",
        &[(
            "sys/kernel/mm/transparent_hugepage/enabled",
            "always madvise [never]\n",
        )],
    );
    for (subject, verdict) in verdicts(&directory.0) {
        let expected = if ["kernel", "SMT", "KSM", "swap"].contains(&subject) {
            Verdict::Good
        } else {
            Verdict::Limited
        };
        assert_eq!(verdict, expected, "{subject}");
    }
}

#[test]
fn side_channels_between_vms_are_reported() {
    let vulnerability = |name| format!("sys/devices/system/cpu/vulnerabilities/{name}");
    let directory = Directory::new(
        "shared",
        &[
            (&vulnerability("retbleed"), "Vulnerable\n"),
            (
                &vulnerability("mds"),
                "Vulnerable: Clear CPU buffers attempted, no microcode\n",
            ),
            (&vulnerability("tsa"), "Not affected\n"),
            ("sys/devices/system/cpu/smt/active", "1\n"),
            ("sys/kernel/mm/ksm/run", "1\n"),
        ],
    );
    let [processor, smt, ksm, _] = HostFiles::in_directory(&directory.0).isolation();
    assert_eq!(processor.verdict, Verdict::Limited);
    assert_eq!(
        processor.detail,
        "vulnerable to attacks by guests: mds, retbleed"
    );
    assert!(smt.detail.starts_with("on: "), "{smt:?}");
    assert_eq!(ksm.verdict, Verdict::Limited);
}

#[test]
fn only_swap_space_on_a_disk_is_reported() {
    let headings = "Filename\tType\tSize\tUsed\tPriority\n";
    for (spaces, expected) in [
        ("", "none on a disk"),
        ("/dev/zram0 partition 8388604 0 100\n", "none on a disk"),
        (
            "/dev/zram0 partition 8388604 0 100\n/swap.img file 4194300 0 -2\n",
            "on: the memory of guests, with its secrets, can be written to /swap.img.",
        ),
    ] {
        let content = format!("{headings}{spaces}");
        let directory = Directory::new("swap", &[("proc/swaps", &content)]);
        let [_, _, _, swap] = HostFiles::in_directory(&directory.0).isolation();
        assert_eq!(swap.verdict, Verdict::Good);
        assert!(swap.detail.starts_with(expected), "{swap:?}");
    }
}

#[test]
fn only_the_parts_of_a_state_about_guests_count() {
    // The states are those of Linux.
    for (state, expected) in [
        ("Not affected", false),
        ("Mitigation: Clear CPU buffers; SMT vulnerable", false),
        (
            "Mitigation: PTE Inversion; VMX: cache flushes, SMT vulnerable",
            false,
        ),
        ("Mitigation: PTE Inversion; VMX: vulnerable", true),
        ("KVM: Mitigation: Split huge pages", false),
        ("KVM: Vulnerable", true),
        ("Mitigation: Vulnerable, KVM: Not affected", false),
        (
            "Mitigation: Enhanced / Automatic IBRS; IBPB: conditional; BHI: Vulnerable, KVM: SW loop",
            false,
        ),
        (
            "Mitigation: Enhanced / Automatic IBRS; IBPB: conditional; BHI: Vulnerable",
            true,
        ),
        ("Vulnerable: Safe RET, no microcode", true),
    ] {
        let directory = Directory::new(
            "states",
            &[("sys/devices/system/cpu/vulnerabilities/one", state)],
        );
        let [processor, smt, _, _] = HostFiles::in_directory(&directory.0).isolation();
        assert_eq!(processor.verdict == Verdict::Limited, expected, "{state}");
        assert!(smt.detail.starts_with("unknown: "), "{smt:?}");
    }
}

#[test]
fn a_container_without_a_device_has_another_fix() {
    for (error, expected) in [(Errno::PERM, "container"), (Errno::ACCESS, "usermod")] {
        let refused = HypervisorError::Open {
            interface: "/dev/kvm",
            source: error.into(),
        };
        let finding = kvm::finding(Err(refused));
        assert_eq!(finding.code, Some(ErrorCode::KvmNotAllowed));
        assert!(finding.fix.unwrap().contains(expected), "{error}");
    }
}

#[test]
fn a_host_without_access_to_page_faults_can_run_vms() {
    for (is_permitted, has_device, verdict) in [
        (true, false, Verdict::Good),
        (false, true, Verdict::Limited),
        (false, false, Verdict::Limited),
    ] {
        let finding = guest_memory::access_finding(is_permitted, has_device);
        assert_eq!(finding.verdict, verdict, "{}", finding.detail);
        assert!(failure(&[finding]).is_none());
    }
}

#[test]
fn every_kvm_failure_has_a_separate_code() {
    let open = |kind: io::ErrorKind| HypervisorError::Open {
        interface: "/dev/kvm",
        source: kind.into(),
    };
    for (error, code) in [
        (
            open(io::ErrorKind::PermissionDenied),
            ErrorCode::KvmNotAllowed,
        ),
        (open(io::ErrorKind::NotFound), ErrorCode::NoKvm),
        (
            HypervisorError::MissingCapability {
                capability: "KVM_CAP_IRQFD",
            },
            ErrorCode::KvmTooOld,
        ),
        (
            HypervisorError::Refused {
                action: "create a VM",
                source: io::ErrorKind::ResourceBusy.into(),
            },
            ErrorCode::HostExhausted,
        ),
        (
            HypervisorError::PageSize {
                size: ByteSize::from_kib(64),
            },
            ErrorCode::HostPageSize,
        ),
    ] {
        let findings = [disk_requests::finding(Ok(())), kvm::finding(Err(error))];
        assert_eq!(failure(&findings).unwrap().code, code);
    }
    let good = [disk_requests::finding(Ok(())), kvm::finding(Ok(()))];
    assert!(failure(&good).is_none());
}

#[test]
fn a_host_without_io_uring_can_run_vms() {
    let refused = disk_requests::finding(Err(io::ErrorKind::PermissionDenied.into()));
    assert_eq!(refused.verdict, Verdict::Limited);
    assert!(failure(&[refused]).is_none());
}

#[test]
fn a_host_without_landlock_can_run_vms() {
    for (support, verdict) in [
        (PathRulesSupport::Full, Verdict::Good),
        (PathRulesSupport::Partial, Verdict::Limited),
        (PathRulesSupport::Missing, Verdict::Limited),
    ] {
        let finding = path_rules::finding(support);
        assert_eq!(finding.verdict, verdict, "{support:?}");
        assert!(failure(&[finding]).is_none());
    }
}

#[test]
fn an_old_kernel_limits_the_operations_on_guest_memory() {
    for (reports_use, provides_memory, expected) in [
        (true, true, Verdict::Good),
        (true, false, Verdict::Limited),
        (false, true, Verdict::Limited),
        (false, false, Verdict::Limited),
    ] {
        let finding = guest_memory::finding(reports_use, provides_memory);
        assert_eq!(finding.verdict, expected, "{}", finding.detail);
        assert!(failure(&[finding]).is_none());
    }
}

#[test]
fn the_json_output_contains_the_code() {
    let missing = HypervisorError::Open {
        interface: "/dev/kvm",
        source: io::ErrorKind::NotFound.into(),
    };
    let json = serde_json::to_value(kvm::finding(Err(missing))).unwrap();
    assert_eq!(json["code"], ErrorCode::NoKvm.to_string());
    assert_eq!(json["verdict"], "failed");
    let good = serde_json::to_value(disk_requests::finding(Ok(()))).unwrap();
    assert!(good.get("fix").is_none() && good.get("code").is_none());
}
