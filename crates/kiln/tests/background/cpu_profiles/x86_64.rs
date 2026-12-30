//! Tests of CPU levels, and of features that only some x86-64 processors have.

use std::fs;

use kiln_lab_files::run_program;
use serde_json::{Value, json};

use super::{expect_the_same_flags_later, flags, flags_and_count, profile_of_host};
use crate::user::{COUNT, User};

/// Features that no CPU level contains, but that most hosts support.
const HIDDEN: [&str; 4] = ["rdseed", "sha_ni", "avx512f", "fsgsbase"];

#[test]
#[ignore = "needs a lab host"]
fn a_cpu_level_survives_a_reboot() {
    let user = User::new();
    let how = ["run", "--detach", "--cpu-profile=x86-64-v2"];
    user.run_script(&how, "web", &flags_and_count());
    let first = flags(&user, "web");
    assert!(first.contains("sse4_2"), "{first:?}");
    for hidden in HIDDEN {
        assert!(!first.contains(hidden), "{hidden} in {first:?}");
    }
    let profile = &user.inspect("web")["spec"]["cpu"]["profile"];
    assert_eq!(*profile, json!({ "level": "x86-64-v2" }));

    expect_the_same_flags_later(&user, &first);
}

#[test]
#[ignore = "needs a lab host"]
fn a_profile_with_missing_features_is_refused() {
    let user = User::new();
    let (file, mut profile) = profile_of_host(&user);
    let features = profile["features"].as_array_mut().unwrap();
    // Only Intel processors have the first feature, and only AMD processors have the second one.
    features.extend(["hle", "sse4a"].map(Value::from));
    fs::write(&file, profile.to_string()).unwrap();
    user.expect_failure(&["cpu", "check", &file], 1, "KILN-E0417");
    let own = format!("--cpu-profile={file}");
    let command = user.script_command(&["run", "--detach", &own], "web", COUNT, &[]);
    let output = run_program(&mut { command }).unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("KILN-E0417"), "{error}");
    assert!(error.contains("hle") || error.contains("sse4a"), "{error}");
    let other = user.script_command(&["run", "--cpu-profile=v3"], "web", COUNT, &[]);
    let error = String::from_utf8(run_program(&mut { other }).unwrap().stderr).unwrap();
    assert!(
        error.contains("KILN-E0207") && error.contains("x86-64-v3"),
        "{error}"
    );
}
