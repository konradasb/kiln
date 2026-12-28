//! The guard terminates the hosts of a task that ends for any reason. A script replaces the program
//! `aws`.
#![cfg(unix)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs, process};

/// Records each request, and reports one host until its termination.
const SCRIPT: &str = r#"#!/bin/sh
cd "$(dirname "$0")" || exit
echo "$*" >>requests
case $2 in
terminate-instances) touch terminated; echo '{}' ;;
*) if [ -e terminated ]; then echo '[]'; else echo '["i-1"]'; fi ;;
esac
"#;

/// Creates a directory with the script.
fn directory_with_script(name: &str) -> PathBuf {
    let directory = env::temp_dir().join(format!("kiln-xtask-{name}-{}", process::id()));
    fs::create_dir_all(&directory).unwrap();
    let script = directory.join("aws");
    fs::write(&script, SCRIPT).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    directory
}

/// Returns a command for the hosts that uses the script in this directory.
fn host_command(directory: &Path, arguments: &[&str]) -> Command {
    let path = env::var("PATH").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command
        .arg("host")
        .args(arguments)
        .env("PATH", format!("{}:{path}", directory.display()))
        .env_remove("KILN_AWS_PROJECT");
    command
}

#[test]
fn the_hosts_of_a_killed_task_are_terminated() {
    let directory = directory_with_script("guard");
    let mut guard = host_command(&directory, &["guard", "kiln-7"]);
    // `sleep` is the task: it holds the pipe to the guard until it is killed.
    let mut task = Command::new("sleep")
        .arg("60")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut guard = guard.stdin(task.stdout.take().unwrap()).spawn().unwrap();
    assert_eq!(guard.try_wait().unwrap(), None);
    assert!(!directory.join("requests").exists());

    task.kill().unwrap();
    task.wait().unwrap();
    assert!(guard.wait().unwrap().success());
    let requests = fs::read_to_string(directory.join("requests")).unwrap();
    let requests: Vec<_> = requests.lines().collect();
    assert!(requests[0].contains("--filters Name=client-token,Values=kiln-7-* "));
    assert!(requests[1].starts_with("ec2 terminate-instances --instance-ids i-1 "));
    assert_eq!(requests.len(), 3);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn all_hosts_of_the_project_can_be_terminated() {
    let directory = directory_with_script("stop");
    for (variable, project) in [(None, "kiln-e2e"), (Some("team-7"), "team-7")] {
        let mut stop = host_command(&directory, &["stop"]);
        stop.envs(variable.map(|name| ("KILN_AWS_PROJECT", name)));
        assert!(stop.status().unwrap().success());
        let requests = fs::read_to_string(directory.join("requests")).unwrap();
        assert!(requests.contains(&format!("Name=tag:Project,Values={project} ")));
        assert!(requests.contains("ec2 terminate-instances --instance-ids i-1 "));
        let profile = format!(" --profile {project}-lab ");
        assert!(requests.lines().all(|request| request.contains(&profile)));
        fs::remove_file(directory.join("requests")).unwrap();
        fs::remove_file(directory.join("terminated")).unwrap();
    }
    fs::remove_dir_all(directory).unwrap();
}
