//! The tests that cannot pass on some host kernels, or not in a nested VM.
//!
//! The list contains only failures whose cause is known and outside of Kiln. A listed test still
//! runs, and the report names it if it passes. `docs/versions-and-support.md` describes the
//! features that older kernels lack.

use super::HostKernel;

/// A test that fails on a host kernel.
#[derive(Clone, Copy, Debug)]
pub(super) struct ExpectedFailure {
    /// The name of the test program, without the hash from Cargo.
    pub(super) program: &'static str,
    /// The name of the test.
    pub(super) test: &'static str,
    /// Why the test fails.
    pub(super) reason: &'static str,
}

/// Tests that fail for the same reason.
struct Cause {
    /// The reason.
    reason: &'static str,
    /// The first kernel on which the tests pass, if there is one.
    fixed_in: Option<HostKernel>,
    /// The test programs, and the tests in each of them.
    tests: &'static [(&'static str, &'static [&'static str])],
}

/// Returns the expected failures on a host kernel in a nested VM.
pub(super) fn expected_failures(kernel: HostKernel) -> Vec<ExpectedFailure> {
    let causes = CAUSES.iter().filter(|cause| cause.applies_to(kernel));
    causes.flat_map(Cause::failures).collect()
}

impl Cause {
    /// Returns whether the tests fail on this kernel.
    fn applies_to(&self, kernel: HostKernel) -> bool {
        self.fixed_in.is_none_or(|fixed_in| kernel < fixed_in)
    }

    /// Returns all tests with this cause.
    fn failures(&self) -> impl Iterator<Item = ExpectedFailure> {
        self.tests.iter().flat_map(|(program, tests)| {
            tests.iter().map(|test| ExpectedFailure {
                program,
                test,
                reason: self.reason,
            })
        })
    }
}

/// All causes. The features of a kernel between two tested ones count for the next tested one.
const CAUSES: &[Cause] = &[
    Cause {
        reason: "nested KVM offers no registers of the performance monitoring unit",
        fixed_in: None,
        tests: &[(
            "linux_guests",
            &["released_snapshots::vms_of_all_releases_are_restored"],
        )],
    },
    Cause {
        reason: "the clock of a new guest in a nested VM is up to a few seconds behind",
        fixed_in: None,
        tests: &[(
            "background",
            &[
                "guest_clock::a_restored_guest_can_keep_its_own_time",
                "guest_clock::the_clock_is_correct_after_a_long_pause",
            ],
        )],
    },
    Cause {
        reason: "memory that is loaded on demand requires Linux 6.8",
        fixed_in: Some(HostKernel::Linux6_12),
        tests: LAZY_MEMORY,
    },
    Cause {
        reason: "the record of the used pages requires Linux 6.7",
        fixed_in: Some(HostKernel::Linux6_12),
        tests: USED_PAGES,
    },
    Cause {
        reason: "the number of dirty pages of a file requires Linux 6.5",
        fixed_in: Some(HostKernel::Linux6_12),
        tests: &[(
            "linux_guests",
            &["saved_disks::a_snapshot_makes_its_excluded_disks_durable"],
        )],
    },
    Cause {
        reason: "Landlock rules for TCP connections require Linux 6.7",
        fixed_in: Some(HostKernel::Linux6_12),
        tests: &[
            (
                "kiln_confinement",
                &[
                    "paths::tests::a_download_connects_to_every_port_and_listens_on_none",
                    "paths::tests::only_the_port_of_a_rule_accepts_a_connection",
                ],
            ),
            ("violations", &["the_landlock_rules_limit_a_download"]),
        ],
    },
    Cause {
        reason: "Landlock rules for abstract Unix sockets require Linux 6.12",
        fixed_in: Some(HostKernel::Linux6_12),
        tests: &[(
            "kiln_confinement",
            &["paths::tests::a_socket_without_a_path_is_out_of_reach"],
        )],
    },
    Cause {
        reason: "extended attributes on tmpfs require Linux 6.6",
        fixed_in: Some(HostKernel::Linux6_12),
        tests: EXTENDED_ATTRIBUTES,
    },
];

/// The tests that need `UFFDIO_MOVE`, with which Kiln withholds memory.
const LAZY_MEMORY: &[(&str, &[&str])] = &[
    (
        "background",
        &[
            "memory_server::a_memory_server_provides_the_memory",
            // Without withheld memory, the span of the late loading is missing.
            "tracing::the_operations_of_a_vm_belong_to_the_trace_of_the_caller",
        ],
    ),
    ("go-sdk", &["TestAMemoryServerGivesAVMItsMemory"]),
    (
        "jail",
        &[
            "a_jailed_vm_exports_its_spans_to_a_file",
            "a_jailed_vm_has_no_privileges_and_sees_only_its_root",
        ],
    ),
    (
        "kiln_block",
        &["tests::a_write_waits_for_withheld_memory_and_fails_if_it_is_lost"],
    ),
    (
        "kiln_boot",
        &[
            "guest_images::tests::a_running_guest_finds_the_same_memory_as_after_a_complete_load",
            "guest_images::tests::a_truncated_file_is_an_error",
            "guest_images::tests::holes_of_a_file_are_neither_withheld_nor_loaded",
            "guest_images::tests::unused_zero_pieces_are_skipped",
        ],
    ),
    (
        "kiln_fuzz",
        &[
            "tests::every_target_takes_any_bytes",
            "tests::generated_inputs_reach_each_state",
        ],
    ),
    (
        "kiln_memory",
        &[
            "withheld_memory::tests::a_blocked_access_can_be_provided_with_zeros",
            "withheld_memory::tests::an_access_blocks_until_its_page_arrives",
            "withheld_memory::tests::missing_pages_become_zeros_on_drop",
        ],
    ),
    (
        "kiln_paging",
        &[
            "lazy_memory::tests::a_discarded_page_is_loaded_again",
            "lazy_memory::tests::a_page_is_read_from_the_newest_file",
            "lazy_memory::tests::an_access_loads_its_piece",
            "lazy_memory::tests::an_unreadable_piece_blocks_its_readers",
            "served_memory::tests::a_stop_request_ends_the_transfer",
            "served_memory::tests::an_access_loads_its_piece",
            "served_memory::tests::missing_memory_blocks_its_readers",
            "served_memory::tests::ranges_with_waiting_threads_have_priority",
            "served_memory::tests::restarts::a_silent_server_is_left_for_another_one",
            "served_memory::tests::restarts::a_stop_request_does_not_wait_for_another_server",
            "served_memory::tests::restarts::a_waiting_thread_continues_with_another_server",
            "served_memory::tests::zeros_wake_the_threads_that_wait_for_them",
        ],
    ),
    (
        "kiln_vmm",
        &["machine::pager::tests::a_thread_finds_the_loss_after_the_end_of_the_wait"],
    ),
    (
        "linux_guests",
        &[
            "balloon::a_balloon_works_while_memory_is_missing",
            "growing_memory::a_memory_server_serves_only_plugged_memory",
            "lifecycle::an_unreadable_boot_file_stops_the_vm",
            "memory_server::a_failed_or_unresponsive_server_stops_the_vm",
            "memory_server::a_guest_does_not_need_its_server_after_a_reboot",
            "memory_server::a_guest_restored_from_a_server_is_complete",
            "memory_server::a_working_set_recorded_from_files_is_a_hint_for_a_server",
            "memory_server::an_incremental_snapshot_does_not_load_unchanged_memory",
            "restarted_memory_server::a_begun_pause_does_not_wait_for_the_server",
            "restarted_memory_server::a_guest_survives_restarts_of_its_server",
            "restarted_memory_server::a_restarted_server_must_return_in_time_with_the_same_memory",
            "restarted_memory_server::a_vm_can_be_paused_and_stopped_without_its_server",
            "restarted_memory_server::\
             a_vm_whose_devices_wait_for_memory_can_be_killed_and_started_again",
        ],
    ),
];

/// The tests that need the ioctl `PAGEMAP_SCAN`, which reports the used pages of a process.
const USED_PAGES: &[(&str, &[&str])] = &[
    (
        "background",
        &[
            "narrow_filters::every_operation_is_possible_with_the_narrowest_filter",
            "snapshots::a_restored_vm_continues_from_the_snapshot",
            "snapshots::an_unprivileged_user_can_record_a_working_set",
        ],
    ),
    (
        "function-service",
        &["clones of a snapshot serve requests on demand"],
    ),
    ("go-sdk", &["TestAVMGoesOnFromSnapshots"]),
    (
        "jail",
        &["snapshots::a_snapshot_of_a_jailed_vm_uses_files_of_the_client"],
    ),
    (
        "kiln_bench",
        &[
            "fleet::tests::every_vmm_starts_guests_concurrently",
            "jailed_restore::tests::guests_are_restored_in_several_jails",
        ],
    ),
    (
        "kiln_memory",
        &[
            "guest_memory::tests::reserved_pages::reserved_pages_are_allocated_and_cleared",
            "guest_memory::whole_file::tests::only_used_pages_are_read",
            "page_use::tests::only_used_pages_are_counted",
            "present_pages::tests::the_page_table_of_another_process_is_not_used",
        ],
    ),
    (
        "linux_guests",
        &[
            "forks::a_parent_regains_its_huge_pages_after_its_child_has_ended",
            "huge_pages::a_guest_runs_in_reserved_pages",
            "working_sets::a_guest_with_a_working_set_is_complete",
        ],
    ),
    ("python-sdk", &["test_a_vm_goes_on_from_snapshots"]),
    ("typescript-sdk", &["a VM continues from snapshots"]),
];

/// The tests of a shared directory with extended attributes, whose files are in `/tmp`.
const EXTENDED_ATTRIBUTES: &[(&str, &[&str])] = &[
    (
        "kiln_file_server",
        &[
            "server::tests::extended_attributes::\
             a_change_of_a_program_removes_its_capabilities",
            "server::tests::extended_attributes::a_file_has_extended_attributes",
            "server::tests::extended_attributes::\
             a_read_only_directory_keeps_its_extended_attributes",
            "server::tests::extended_attributes::attributes_of_the_host_are_hidden",
            "server::tests::extended_attributes::\
             attributes_with_a_meaning_on_the_host_do_not_reach_it",
            "server::tests::extended_attributes::\
             only_files_and_directories_have_extended_attributes",
        ],
    ),
    (
        "linux_guests",
        &["shares::a_guest_has_an_overlay_file_system_on_a_shared_directory"],
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use super::*;
    use crate::process::{output, workspace_root};

    /// Returns the paths and the texts of all source files that can contain tests.
    fn sources() -> Vec<(String, String)> {
        let mut list = Command::new("git");
        list.args(["ls-files", "*.rs", "*.go", "*.py", "*.ts"]);
        let list = output(list.current_dir(workspace_root())).unwrap();
        let read = |path: &str| {
            let text = fs::read_to_string(workspace_root().join(path)).ok()?;
            Some((path.to_owned(), text))
        };
        list.lines().filter_map(read).collect()
    }

    /// Returns whether a source file contains this test, with its modules.
    fn defines((path, content): &(String, String), test: &str) -> bool {
        let mut modules: Vec<&str> = test.split("::").collect();
        let name = modules.pop().unwrap();
        let keywords = ["fn", "func", "def"].map(|keyword| format!("{keyword} {name}("));
        let is_function = keywords.iter().any(|function| content.contains(function));
        let path = Path::new(path).with_extension("");
        let is_inside = |module: &&str| {
            path.iter().any(|component| component == *module)
                || content.contains(&format!("mod {module} {{"))
        };
        (is_function || content.contains(&format!("test(\"{name}\"")))
            && modules.iter().all(is_inside)
    }

    #[test]
    fn all_listed_tests_exist_once_in_the_list() {
        let sources = sources();
        let mut listed = BTreeSet::new();
        for ExpectedFailure { program, test, .. } in CAUSES.iter().flat_map(Cause::failures) {
            assert!(listed.insert((program, test)), "{program} {test} twice");
            let exists = sources.iter().any(|source| defines(source, test));
            assert!(exists, "there is no test {test}");
        }
    }

    #[test]
    fn only_old_kernels_lack_features() {
        let count = |kernel| expected_failures(kernel).len();
        assert_eq!(count(HostKernel::Linux7_3), 3);
        assert_eq!(count(HostKernel::Linux6_12), 3);
        assert!(count(HostKernel::Linux6_1) > 50);
    }
}
