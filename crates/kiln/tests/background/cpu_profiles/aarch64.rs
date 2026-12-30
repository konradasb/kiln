//! Tests of profiles for aarch64.

use std::fs;

use kiln_lab_files::wait_until;
use serde_json::Value;

use super::{expect_the_same_flags_later, flags, flags_and_count, profile_of_host};
use crate::user::User;

#[test]
#[ignore = "needs a lab host"]
fn hidden_features_stay_hidden() {
    let user = User::new();
    let how = [
        "run",
        "--detach",
        "--set=cpu.count=2",
        "--set=cpu.profile.architecture=aarch64",
        r#"--set=cpu.profile.without=["aes","atomics","sve"]"#,
    ];
    user.run_script(&how, "web", &flags_and_count());
    let first = flags(&user, "web");
    assert!(first.contains("crc32"), "{first:?}");
    // `pmull` depends on `aes`. Not every test host has SVE.
    for hidden in ["aes", "pmull", "atomics", "sve"] {
        assert!(!first.contains(hidden), "{hidden} in {first:?}");
    }
    expect_the_same_flags_later(&user, &first);
}

#[test]
#[ignore = "needs a lab host"]
fn a_profile_for_another_processor_is_refused() {
    let user = User::new();
    let (file, profile) = profile_of_host(&user);
    let expect = |field: &str, value: Value, cause: &str| {
        let mut changed = profile.clone();
        changed[field] = value;
        fs::write(&file, changed.to_string()).unwrap();
        user.expect_failure(&["cpu", "check", &file], 1, "KILN-E0417");
        let error = user.try_kiln(&["cpu", "check", &file]).error;
        assert!(error.contains(cause), "{error}");
    };
    // No server processor of 2026 has this feature.
    let mut features = profile["features"].as_array().unwrap().clone();
    features.push("lse128".into());
    expect("features", features.into(), "lse128");
    expect("midr", "0x413fd0c1".into(), "0x413fd0c1");
    let error = user.try_kiln(&["cpu", "check", "x86-64-v2"]).error;
    assert!(error.contains("KILN-E0417"), "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_reboot_of_the_guest_preserves_the_profile() {
    let user = User::new();
    let how = [
        "run",
        "--detach",
        "--set=lifecycle.on_reboot=restart",
        "--set=cpu.profile.architecture=aarch64",
        r#"--set=cpu.profile.without=["atomics"]"#,
    ];
    // The process of the VM is already confined when it creates the vCPUs again.
    let script = "busybox mount -t proc proc /proc; busybox grep -m1 ^Features /proc/cpuinfo; \
        busybox reboot -f";
    user.run_script(&how, "web", script);
    let features = || {
        let logs = user.kiln(&["logs", "web"]);
        let lines = logs.lines().filter(|line| line.starts_with("Features"));
        lines.map(str::to_owned).collect::<Vec<_>>()
    };
    wait_until("three boots", || features().len() > 3);
    let features = features();
    assert!(features[0].contains("crc32"), "{features:?}");
    // The output of the last boot can be incomplete.
    for line in &features[..3] {
        assert_eq!(line, &features[0]);
        assert!(!line.contains("atomics"), "{line}");
    }
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}
