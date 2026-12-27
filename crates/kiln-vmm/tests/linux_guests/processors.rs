//! Several vCPUs, and memory on both sides of the 32-bit MMIO gap.

use kiln_units::ByteSize;

use crate::machine::{run_script, spec_with_root};

#[test]
#[ignore = "needs a lab host"]
fn linux_uses_all_vcpus_and_all_memory() {
    let mut spec = spec_with_root();
    spec.cpu.count = 3;
    spec.memory.size = ByteSize::from_gib(4);
    let output = run_script(
        spec,
        "busybox mount -t proc proc /proc; echo CPUS $(busybox nproc); \
         busybox grep MemTotal /proc/meminfo; busybox grep -e LOC: -e arch_timer /proc/interrupts",
    );
    assert!(output.contains("CPUS 3"), "not 3 CPUs in:\n{output}");
    // For example `MemTotal:  3990272 kB`, which excludes the memory of the kernel image.
    let memory = output
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"));
    let memory = memory.unwrap().trim().trim_end_matches(" kB");
    assert!(memory.parse::<u32>().unwrap() > 3_900_000, "{memory} kB");
    // Each CPU has timer interrupts, so each of them has run.
    let timers = output
        .lines()
        .find(|line| line.trim().starts_with("LOC:") || line.ends_with("arch_timer"));
    let counts: Vec<u32> = timers
        .unwrap()
        .split_whitespace()
        .skip(1)
        .map_while(|word| word.parse().ok())
        .collect();
    assert!(counts.len() == 3 && !counts.contains(&0), "{counts:?}");
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_guest_sees_the_microcode_revision_of_the_host() {
    let revision = |text: &str| {
        let line = text.lines().find(|line| line.starts_with("microcode"));
        line.and_then(|line| Some(line.split_once(':')?.1.trim().to_owned()))
    };
    let host = revision(&std::fs::read_to_string("/proc/cpuinfo").unwrap()).unwrap();
    let mut spec = spec_with_root();
    spec.cpu.count = 2;
    let output = run_script(
        spec,
        "busybox mount -t proc proc /proc; busybox grep microcode /proc/cpuinfo",
    );
    let guest: Vec<_> = output.lines().filter_map(revision).collect();
    assert_eq!(guest, [host.clone(), host], "{output}");
}
