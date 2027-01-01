//! Tests of `kiln metrics`.

use std::fs;
use std::path::Path;

use kiln_lab_files::wait_until;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use crate::user::{COUNT, FORKABLE, Outcome, Storage, User};
use crate::{kill as kill_process, panics};

/// Returns the value of a sample, which is a metric with its labels.
fn number(document: &str, sample: &str) -> f64 {
    let line = document.lines().find_map(|line| line.strip_prefix(sample));
    let value = line.and_then(|rest| rest.strip_prefix(' '));
    assert!(
        value.is_some(),
        "the sample {sample} is missing in {document}"
    );
    value.unwrap().parse().unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn one_document_contains_the_metrics_of_all_vms() {
    let user = User::new();
    assert_eq!(user.kiln(&["metrics"]), "");
    let script = "busybox dd if=/dev/vda of=/dev/null bs=1M count=16; \
                  while true; do :; done";
    let flags = ["run", "--detach", "--set=balloon.size=16MiB"];
    user.run_script_with(&flags, "web", script, &["--vsock=cid=7"]);
    user.run_script(&["create"], "other", COUNT);
    let read = r#"kiln_disk_bytes_total{vm="web",disk="disk0",operation="read"}"#;
    let mut first = String::new();
    wait_until("16 MiB that the guest reads", || {
        first = user.kiln(&["metrics"]);
        number(&first, read) >= f64::from(16 << 20)
    });
    let state = |vm, state| format!("kiln_vm_state{{vm=\"{vm}\",state=\"{state}\"}}");
    for (sample, expected) in [
        (state("web", "running"), 1.0),
        (state("web", "created"), 0.0),
        (state("other", "created"), 1.0),
        (r#"kiln_vm_vcpus{vm="other"}"#.to_owned(), 1.0),
        (r#"kiln_vsock_open_connections{vm="web"}"#.to_owned(), 0.0),
    ] {
        assert!((number(&first, &sample) - expected).abs() < 0.1, "{sample}");
    }
    // Each metric has one description, regardless of the number of VMs.
    let names = first.lines().filter(|line| line.starts_with("# TYPE "));
    let mut names: Vec<_> = names.collect();
    let count = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), count);

    let busy = r#"kiln_vcpu_cpu_seconds_total{vm="web",vcpu="0"}"#;
    let process = r#"kiln_vm_cpu_seconds_total{vm="web"}"#;
    wait_until("processor time and what the guest says", || {
        let now = user.kiln(&["metrics", "web"]);
        assert!(!now.contains("vm=\"other\""), "{now}");
        let time = number(&now, busy);
        assert!(time <= number(&now, process), "{now}");
        time > number(&first, busy) + 0.1 && now.contains("\nkiln_guest_memory_free_bytes{")
    });

    let exits = r#"kiln_vcpu_kvm_events_total{vm="web",vcpu="0",event="exits"}"#;
    assert!(number(&first, exits) > 0.0, "{first}");
    // This guest never halts, but its vCPU has such a histogram.
    let halts = r#"kiln_vcpu_halt_seconds_count{vm="web",vcpu="0",phase="wait"}"#;
    assert!(number(&first, halts) >= 0.0, "{first}");

    user.kiln(&["pause", "web"]);
    // Some device requests can still be in progress.
    let paused = user.kiln(&["metrics", "web"]);
    assert!((number(&paused, &state("web", "paused")) - 1.0).abs() < 0.1);
    assert!(!paused.contains("kiln_guest_"), "{paused}");
    assert!(number(&paused, read) >= number(&first, read));
    user.expect_failure(&["metrics", "nobody"], 4, "KILN-E0302");
}

/// Returns the reasons with the value 1 in the metrics of a VM.
fn stop_reasons(document: &str, vm: &str) -> Vec<String> {
    let start = format!("kiln_vm_stop_reason{{vm=\"{vm}\",reason=\"");
    let samples = document
        .lines()
        .filter_map(|line| line.strip_prefix(&*start));
    let current = samples.filter_map(|rest| rest.strip_suffix("\"} 1"));
    current.map(str::to_owned).collect()
}

#[test]
#[ignore = "needs a lab host"]
fn the_metrics_contain_the_reason_of_a_stop() {
    let user = User::new();
    panics::run(&user, &["--set=lifecycle.on_panic=stop"]);
    user.run_script(&["run", "--detach"], "off", "busybox poweroff -f");
    user.run_script(&["run", "--detach"], "killed", COUNT);
    user.wait_for_state("web", "stopped");
    user.wait_for_state("off", "stopped");
    let document = user.kiln(&["metrics"]);
    assert_eq!(stop_reasons(&document, "web"), ["crashed"]);
    assert_eq!(stop_reasons(&document, "off"), ["powered-off"]);
    assert_eq!(stop_reasons(&document, "killed"), [""; 0]);
    for (vm, panics) in [("web", 1.0), ("off", 0.0)] {
        let sample = format!("kiln_vm_panics_total{{vm=\"{vm}\"}}");
        assert!((number(&document, &sample) - panics).abs() < 0.1);
    }

    kill_process(&user.inspect("killed")["process"]["id"]);
    user.wait_for_state("killed", "stopped");
    let document = user.kiln(&["metrics"]);
    assert_eq!(stop_reasons(&document, "killed"), ["failed"]);
    // The other VMs keep all of their metrics.
    assert!(number(&document, r#"kiln_vm_vcpus{vm="web"}"#) > 0.5);
    user.kiln(&["start", "killed"]);
    let document = user.kiln(&["metrics", "killed"]);
    assert_eq!(stop_reasons(&document, "killed"), [""; 0]);
    assert!(number(&document, r#"kiln_vm_state{vm="killed",state="running"}"#) > 0.5);
}

#[test]
#[ignore = "needs a lab host"]
fn the_metrics_show_a_process_that_does_not_respond() {
    let user = User::new();
    for vm in ["web", "other"] {
        user.run_script(&["run", "--detach"], vm, COUNT);
    }
    let process = user.inspect("web")["process"]["id"].as_i64().unwrap();
    let process = Pid::from_raw(process.try_into().unwrap());
    kill(process, Signal::SIGSTOP).unwrap();
    // This takes as long as the time limit of a request.
    let Outcome {
        code,
        output: stopped,
        error,
    } = user.try_kiln(&["metrics"]);
    kill(process, Signal::SIGCONT).unwrap();
    assert_eq!(code, Some(0), "{error}");
    assert_eq!(error, "warning: `web`: the request timed out\n");
    let responding = |vm| format!("kiln_vm_process_responding{{vm=\"{vm}\"}}");
    assert!(number(&stopped, &responding("web")) < 0.5);
    assert!(!stopped.contains("kiln_vm_state{vm=\"web\""), "{stopped}");
    assert!(number(&stopped, &responding("other")) > 0.5);
    let continued = user.kiln(&["metrics"]);
    assert!(number(&continued, &responding("web")) > 0.5);
}

/// Returns the file server of a shared directory, which is the process with this current
/// directory.
fn file_server_of(directory: &Path) -> Option<Pid> {
    let processes = fs::read_dir("/proc").unwrap();
    let mut numbers = processes.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok());
    numbers
        .find(|number: &i32| {
            fs::read_link(format!("/proc/{number}/cwd")).is_ok_and(|current| current == directory)
        })
        .map(Pid::from_raw)
}

#[test]
#[ignore = "needs a lab host"]
fn the_metrics_of_a_shared_directory_reveal_the_exit_of_its_server() {
    let user = User::new();
    let directory = Storage::new("metrics-share");
    let script = "busybox mount -t virtiofs share0 /mnt; \
                  busybox dd if=/dev/zero of=/mnt/file bs=1M count=2; \
                  while true; do busybox sleep 1; done";
    let share = format!("--share={}", directory.path());
    user.run_script_with(&["run", "--detach"], "web", script, &[&share]);
    let sample = |name, label: &str| format!(r#"{name}{{vm="web",share="share0"{label}}}"#);
    let sent = sample("kiln_share_bytes_total", r#",direction="send""#);
    let mut document = String::new();
    wait_until("2 MiB that the guest writes", || {
        document = user.kiln(&["metrics", "web"]);
        number(&document, &sent) >= f64::from(2 << 20)
    });
    let running = sample("kiln_share_server_running", "");
    assert!(number(&document, &running) > 0.5, "{document}");
    assert!(number(&document, &sample("kiln_share_requests_total", "")) > 2.0);
    assert!(number(&document, &sample("kiln_share_failures_total", "")) < 0.5);

    kill(
        file_server_of(Path::new(directory.path())).unwrap(),
        Signal::SIGKILL,
    )
    .unwrap();
    // The guest does not use the directory any more, so no request encounters the exit.
    wait_until("the exit of the file server", || {
        number(&user.kiln(&["metrics", "web"]), &running) < 0.5
    });
}

#[test]
#[ignore = "needs a lab host"]
fn the_metrics_count_snapshots_and_forks() {
    let user = User::new();
    user.run_script(&["run", "--detach", FORKABLE], "web", COUNT);
    let check = |expected: &[(&str, f64)]| {
        let document = user.kiln(&["metrics", "web"]);
        for (labels, count) in expected {
            let sample = format!("kiln_vm_operations_total{{vm=\"web\",{labels}}}");
            assert!((number(&document, &sample) - count).abs() < 0.1, "{sample}");
        }
    };
    let completed = r#"operation="snapshot",result="completed""#;
    let failed = r#"operation="snapshot",result="failed""#;
    let forks = r#"operation="fork",result="completed""#;
    check(&[(completed, 0.0), (failed, 0.0), (forks, 0.0)]);

    let path = |name: &str| user.directory.join(name).to_str().unwrap().to_owned();
    let (full, changes) = (path("full"), path("changes"));
    user.kiln(&["snapshot", "create", "web", &full]);
    // The VM does not track the changes of its memory.
    let refused = ["snapshot", "create", "--parent", &full, "web", &changes];
    assert_ne!(user.try_kiln(&refused).code, Some(0));
    user.kiln(&["fork", "--name=child", "web"]);
    check(&[(completed, 1.0), (failed, 1.0), (forks, 1.0)]);
    let log = user.kiln(&["logs", "--kiln", "web"]);
    assert!(log.contains("warn: web: the snapshot has failed"), "{log}");
}
