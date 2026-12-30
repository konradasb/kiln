//! Tests of CPU profiles: the output for the host, and the CPU features in the guest.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::process::Stdio;

use kiln_lab_files::end_of;
use serde_json::Value;

use crate::snapshots::wait_until_it_counts;
use crate::user::{COUNT, User};

#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "x86_64")]
mod x86_64;

/// The label of the features in `/proc/cpuinfo`.
const LABEL: &str = if cfg!(target_arch = "x86_64") {
    "flags"
} else {
    "Features"
};

/// Returns a script that prints the features in `/proc/cpuinfo`, and then counts.
fn flags_and_count() -> String {
    format!(
        "busybox mount -t proc proc /proc; busybox grep -m1 ^{LABEL} /proc/cpuinfo; \
         echo PRINTED; {COUNT}"
    )
}

/// Returns the features in the last such output of a guest.
fn flags(user: &User, name: &str) -> BTreeSet<String> {
    user.wait_for_output(name, "PRINTED\r\n");
    let logs = user.kiln(&["logs", name]);
    let line = logs.lines().rfind(|line| line.starts_with(LABEL));
    let (_, flags) = line.unwrap().split_once(':').unwrap();
    flags.split_whitespace().map(str::to_owned).collect()
}

/// Writes the profile of this host to a file, and returns its path and the profile.
fn profile_of_host(user: &User) -> (String, Value) {
    // Standard error can contain warnings about unknown features of this host.
    let outcome = user.try_kiln(&["cpu", "profile"]);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    let file = user.directory.join("host.json");
    fs::write(&file, &outcome.output).unwrap();
    let profile = serde_json::from_str(&outcome.output).unwrap();
    (file.to_str().unwrap().to_owned(), profile)
}

#[test]
#[ignore = "needs a lab host"]
fn the_host_profile_contains_all_features() {
    let user = User::new();
    let (file, profile) = profile_of_host(&user);
    let common = user.kiln(&["cpu", "common", &file, &file]);
    assert_eq!(serde_json::from_str::<Value>(&common).unwrap(), profile);
    user.kiln(&["cpu", "check", &file]);

    let own = format!("--cpu-profile={file}");
    user.run_script(&["run", "--detach", &own], "limited", &flags_and_count());
    // On x86-64, the profile excludes nested virtualization.
    let free = match LABEL {
        "flags" => r#"--set=cpu.profile.without=["vmx","svm"]"#,
        _ => "--set=cpu.count=1",
    };
    user.run_script(&["run", "--detach", free], "free", &flags_and_count());
    assert_eq!(flags(&user, "limited"), flags(&user, "free"));
    for name in ["limited", "free"] {
        user.kiln(&["rm", "--force", name]);
    }
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_host_can_check_a_snapshot_before_the_restore() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", &flags_and_count());
    let flags = flags(&user, "web");
    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let (directory, stream) = (path("snapshot"), path("stream"));
    user.kiln(&["snapshot", "create", "web", &directory]);
    let mut creation = user.command(&["snapshot", "create", "web", "-"]);
    creation.stdout(File::create(&stream).unwrap());
    assert!(end_of(&mut creation.spawn().unwrap()).unwrap().success());
    user.kiln(&["rm", "--force", "web"]);

    for snapshot in [&directory, &stream] {
        let answer = user.kiln(&["cpu", "check", snapshot]);
        assert!(answer.contains("can continue the VM"), "{answer}");
        let document = user.kiln(&["snapshot", "inspect", snapshot]);
        let document: Value = serde_json::from_str(&document).unwrap();
        let cpu = &document["cpu"];
        let features = cpu["features"].as_array().unwrap().iter();
        let features: BTreeSet<_> = features.filter_map(Value::as_str).collect();
        let known = ["aes", "sha2", "avx2", "sha_ni", "xsave", "atomics"];
        for flag in known.into_iter().filter(|flag| flags.contains(*flag)) {
            assert!(features.contains(flag), "{flag}: {cpu}");
        }
    }
    let mut check = user.command(&["cpu", "check", "-"]);
    check.stdin(File::open(&stream).unwrap());
    assert!(
        end_of(&mut check.stdout(Stdio::null()).spawn().unwrap())
            .unwrap()
            .success()
    );

    user.expect_failure(&["cpu", "check", &path("absent")], 2, "KILN-E0207");
}

/// Restores the VM `web` from a snapshot, and reboots it. The guest must have these features each
/// time.
fn expect_the_same_flags_later(user: &User, first: &BTreeSet<String>) {
    user.wait_for_output("web", "COUNT 20\r\n");
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    user.kiln(&["rm", "--force", "web"]);
    user.kiln(&["snapshot", "restore", snapshot]);
    wait_until_it_counts(user, "web");
    // The features are identical after a reboot.
    user.kiln(&["stop", "--force", "web"]);
    user.kiln(&["start", "web"]);
    assert_eq!(flags(user, "web"), *first);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}
