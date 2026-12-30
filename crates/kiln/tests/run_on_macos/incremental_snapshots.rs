//! Tests of the record of written pages: incremental snapshots, and the reclaim of free memory.

use std::fs;

use kiln_lab_files::run_program;
use kiln_units::ByteSize;

use super::snapshots::{COMPARE, COUNT, FILL, assert_consecutive};
use super::{Host, refusal};

/// The setting of a VM that supports incremental snapshots.
const TRACKED: &str = "--set=memory.track_changes=true";

impl Host {
    /// Starts a VM that supports incremental snapshots, whose guest has data in its memory and
    /// counts.
    fn start_tracked(&self, arguments: &[&str]) {
        self.start_shell("web", &[&[TRACKED], arguments].concat());
        self.wait_for("web", "Run /bin/sh as init process");
        let mut shell = self.console("web");
        shell.enter(FILL);
        self.wait_for("web", "filled: ");
        shell.enter(COUNT);
        self.wait_for_count("web", 1);
    }

    /// Replaces 2 MiB of the data of a guest. The number must be new, and below 16.
    fn change(&self, name: &str, number: u64) {
        let position = number * 2;
        let command = format!(
            "busybox dd if=/dev/urandom of=/mnt/data bs=1M count=2 seek={position} conv=notrunc; \
             sum=$(busybox md5sum </mnt/data); echo changed $(({number}+0))"
        );
        self.ask(name, &command, &format!("changed {number}"));
    }

    /// Takes an incremental snapshot, and checks that it contains 2 MiB and little more.
    fn save_changes(&self, name: &str, parent: &str, snapshot: &str) {
        let parent = format!("--parent={parent}");
        self.output_of(&["snapshot", "create", &parent, name, snapshot]);
        let pages = fs::read(self.directory.join(snapshot).join("changed-pages")).unwrap();
        let count: u64 = pages.iter().map(|byte| u64::from(byte.count_ones())).sum();
        let size = ByteSize::from_bytes(count * 4096);
        println!("{snapshot}: {size}");
        let expected = ByteSize::from_mib(2)..ByteSize::from_mib(16);
        assert!(expected.contains(&size), "{size}");
    }

    /// Restores a snapshot with its parents, and checks the memory of the guest.
    fn restore(&self, name: &str, load: &str, parents: &[&str], snapshot: &str) {
        let name_argument = format!("--name={name}");
        let parents = parents.iter().map(|parent| format!("--parent={parent}"));
        let parents: Vec<_> = parents.collect();
        let mut arguments = vec!["snapshot", "restore", &name_argument, load];
        arguments.extend(parents.iter().map(String::as_str));
        arguments.push(snapshot);
        self.output_of(&arguments);
        self.ask(name, COMPARE, "memory is 1ntact");
        assert_consecutive(&self.counted(name));
    }
}

/// The guest continues while the files are written, and so does a restored guest.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_chain_of_incremental_snapshots_has_all_changes() {
    let host = Host::new();
    host.start_tracked(&["--cpus=2"]);
    host.output_of(&["snapshot", "create", "web", "0"]);
    for (number, parent, snapshot) in [(1, "0", "1"), (2, "1", "2"), (3, "2", "3")] {
        host.change("web", number);
        host.save_changes("web", parent, snapshot);
    }
    host.output_of(&["rm", "--force", "web"]);
    host.restore("one", "--load=lazy", &["0", "1", "2"], "3");
    host.restore("two", "--load=eager", &["0", "1", "2"], "3");

    host.change("one", 4);
    host.save_changes("one", "3", "4");
    let mut wrong = host.kiln(&["snapshot", "create", "--parent=2", "one", "5"]);
    let refused = refusal(&run_program(&mut wrong).unwrap());
    assert!(refused.contains("KILN-E0509"), "{refused}");
    host.output_of(&["rm", "--force", "two"]);
    host.restore("two", "--load=lazy", &["0", "1", "2", "3"], "4");

    let merge = ["snapshot", "merge", "--output=full", "--parent=0"];
    let parents = ["--parent=1", "--parent=2", "--parent=3", "4"];
    host.output_of(&[&merge[..], &parents[..]].concat());
    host.restore("three", "--load=lazy", &[], "full");
}

/// A fork and an incremental snapshot both make a copy of the memory, and both remove the memory
/// from the guest for a moment. No written page may be forgotten by that.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_fork_does_not_lose_changes() {
    let host = Host::new();
    host.start_tracked(&["--set=lifecycle.forkable=true"]);
    host.output_of(&["snapshot", "create", "web", "0"]);
    host.change("web", 1);
    host.output_of(&["fork", "--name=one", "web"]);
    host.change("web", 2);
    let parent = "--parent=0";
    host.output_of(&["snapshot", "create", parent, "web", "1"]);
    host.restore("two", "--load=lazy", &["0"], "1");
    host.ask("one", COMPARE, "memory is 1ntact");
}

/// The memory that a guest frees is reclaimed at once, also while it writes to other memory.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn free_memory_is_reclaimed() {
    let host = Host::new();
    let balloon = "--set=balloon.free_page_reporting=false";
    host.start_shell("web", &["--cpus=2", balloon]);
    host.wait_for("web", "Run /bin/sh as init process");
    let mut shell = host.console("web");
    shell.enter(FILL);
    host.wait_for("web", "filled: ");
    shell.enter(COUNT);
    let freed = "busybox dd if=/dev/urandom of=/mnt/freed bs=1M count=80; busybox rm /mnt/freed; \
                 echo freed $((1))";
    shell.enter(freed);
    host.wait_for("web", "freed 1");
    let reclaim = || {
        let printed = host.output_of(&["reclaim", "web"]);
        printed.trim().parse::<ByteSize>().unwrap()
    };
    let first = reclaim();
    assert!(first > ByteSize::from_mib(20), "{first}");
    for _ in 0..5 {
        reclaim();
    }
    shell.enter(COMPARE);
    host.wait_for("web", "memory is 1ntact");
    assert_consecutive(&host.counted("web"));
}
