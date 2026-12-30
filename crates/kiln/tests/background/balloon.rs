//! Tests of memory reclaim.

use kiln_lab_files::wait_until;
use serde_json::Value;

use crate::user::{COUNT, User};

/// Returns the JSON output of `kiln balloon`.
pub(crate) fn balloon(user: &User, arguments: &[&str]) -> Value {
    let arguments = [&["balloon", "web", "--output=json"], arguments].concat();
    serde_json::from_str(&user.kiln(&arguments)).unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn the_balloon_reclaims_memory_and_reports_statistics() {
    let user = User::new();
    user.run_script(
        &["run", "--detach", "--set=balloon.size=16MiB"],
        "web",
        COUNT,
    );
    wait_until("the balloon", || {
        balloon(&user, &[])["actual_size"] == "16MiB"
    });
    assert_eq!(balloon(&user, &["--size=32MiB"])["size"], "32MiB");
    wait_until("a larger balloon", || {
        balloon(&user, &[])["actual_size"] == "32MiB"
    });
    assert_eq!(user.inspect("web")["spec"]["balloon"]["size"], "32MiB");
    let table = user.kiln(&["balloon", "web"]);
    assert!(table.contains("\nguest available "), "{table}");

    user.expect_failure(&["balloon", "web", "--size=1GiB"], 2, "balloon.size");
    let reclaimed = user.kiln(&["reclaim", "web"]);
    // This guest has little unused memory that is resident.
    assert!(reclaimed.ends_with("B\n"), "{reclaimed}");
    assert_eq!(user.inspect("web")["state"], "running");
    user.kiln(&["pause", "web"]);
    user.expect_failure(&["reclaim", "web"], 5, "KILN-E0301");
    // The statistics are not available for a stopped VM.
    assert_eq!(balloon(&user, &[])["guest"], Value::Null);
    user.kiln(&["rm", "--force", "web"]);

    user.run_script(&["run", "--detach"], "web", COUNT);
    user.expect_failure(&["balloon", "web"], 5, "KILN-E0310");
    user.expect_failure(&["reclaim", "web"], 5, "KILN-E0310");
}
