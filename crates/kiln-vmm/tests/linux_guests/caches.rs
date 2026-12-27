//! The caches of the host's processor in an aarch64 guest.
#![cfg(target_arch = "aarch64")]

use std::env::current_exe;
use std::fs;
use std::process::Command;

use crate::machine::{run_script, spec_with_root};
use crate::own_process::has_run_with;
use crate::snapshots::Directory;

/// The names of the files that describe a cache.
const NAMES: [&str; 6] = [
    "level",
    "type",
    "size",
    "coherency_line_size",
    "number_of_sets",
    "shared_cpu_list",
];

/// The contents of these files for the caches of a simulated host.
const HOST: [[&str; 6]; 4] = [
    ["1", "Data", "64K", "64", "256", "0"],
    ["1", "Instruction", "32K", "64", "128", "0"],
    ["2", "Unified", "1024K", "64", "2048", "0"],
    ["3", "Unified", "8192K", "64", "8192", "0-7"],
];

/// Runs the calling test in a process that finds the caches of the simulated host in `/sys`.
/// Returns false in that process.
fn has_run_on_simulated_host() -> bool {
    let directory = Directory::new("caches");
    for (index, contents) in HOST.iter().enumerate() {
        let cache = directory.0.join(format!("index{index}"));
        fs::create_dir(&cache).unwrap();
        for (name, content) in NAMES.iter().zip(contents) {
            fs::write(cache.join(name), format!("{content}\n")).unwrap();
        }
    }
    let script = "mount --bind \"$0\" /sys/devices/system/cpu/cpu0/cache && exec \"$@\"";
    let mut command = Command::new("unshare");
    command
        .args(["--mount", "sh", "-c", script])
        .arg(&directory.0)
        .arg(current_exe().unwrap());
    has_run_with(command)
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_knows_the_caches_of_the_host() {
    if has_run_on_simulated_host() {
        return;
    }
    let names = NAMES.join(" ");
    let script = format!(
        "busybox mount -t sysfs none /sys; cd /sys/devices/system/cpu/cpu1/cache; \
         for cache in index*; do cd $cache; echo CACHE $(busybox cat {names}); cd ..; done"
    );
    // A guest with hotplug finds the description in an ACPI table, and others in the device tree.
    for hotplug in [false, true] {
        let mut spec = spec_with_root();
        spec.cpu.count = 3;
        spec.lifecycle.hotplug = hotplug;
        let output = run_script(spec, &script);
        let caches: Vec<_> = output
            .lines()
            .filter_map(|line| line.strip_prefix("CACHE "))
            .collect();
        let expected = [
            "1 Data 64K 64 256 1",
            "1 Instruction 32K 64 128 1",
            "2 Unified 1024K 64 2048 1",
            "3 Unified 8192K 64 8192 0-2",
        ];
        assert_eq!(caches, expected, "{output}");
    }
}
