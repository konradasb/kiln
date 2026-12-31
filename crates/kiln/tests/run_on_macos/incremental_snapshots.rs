//! Tests of the record of written pages: incremental snapshots, and the reclaim of free memory.

use std::fs;

use kiln_lab_files::{run_program, wait_until};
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

/// Returns a command for the shell that fills and frees 80 MiB of memory, and its last output.
fn use_and_free(number: u32) -> (String, String) {
    let command = format!(
        "busybox dd if=/dev/urandom of=/mnt/freed bs=1M count=80; busybox rm /mnt/freed; \
         echo freed $(({number}+0))"
    );
    (command, format!("freed {number}"))
}

/// Takes a snapshot, and returns the size of its memory without pages of zeros. The allocated size
/// of the file is not suitable: APFS sometimes allocates 20 MiB more than the content.
fn saved_size(host: &Host, name: &str, snapshot: &str) -> ByteSize {
    host.output_of(&["snapshot", "create", name, snapshot]);
    let memory = fs::read(host.directory.join(snapshot).join("memory")).unwrap();
    let pages = memory.chunks(4096);
    let used = pages
        .filter(|page| page.iter().any(|byte| *byte != 0))
        .count();
    ByteSize::from_kib(u32::try_from(used).unwrap() * 4)
}

/// The memory that a guest frees is reclaimed at once, also while it writes to other memory. It is
/// reported only once, and is not in the next snapshot.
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
    let reclaim_all = || {
        // Linux reports some of the memory late.
        let sizes = (0..6).map(|_| {
            let printed = host.output_of(&["reclaim", "web"]);
            printed.trim().parse::<ByteSize>().unwrap().as_u64()
        });
        ByteSize::from_bytes(sizes.sum())
    };
    // Linux keeps some of the free memory for itself, usually 16 MiB of the 80 MiB. The next file
    // reuses this part, of which the host then regains less: 48 MiB to 76 MiB in 71 runs.
    let expected = ByteSize::from_mib(40)..ByteSize::from_mib(100);
    let (command, output) = use_and_free(1);
    host.ask("web", &command, &output);
    let first = reclaim_all();
    assert!(expected.contains(&first), "{first}");

    // The snapshot makes a copy of the memory, which prevents the usual way to free it.
    let (command, output) = use_and_free(2);
    host.ask("web", &command, &output);
    let before = saved_size(&host, "web", "before");
    let second = reclaim_all();
    assert!(expected.contains(&second), "{second}");
    let after = saved_size(&host, "web", "after");
    println!("reclaimed {first} and {second}, snapshots with {before} and {after}");
    assert!(after < before.checked_sub(ByteSize::from_mib(40)).unwrap());

    shell.enter(COMPARE);
    host.wait_for("web", "memory is 1ntact");
    assert_consecutive(&host.counted("web"));
}

/// Linux reports free memory only after some seconds.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn the_balloon_returns_free_memory() {
    let host = Host::new();
    host.start_shell("web", &["--set=balloon.free_page_reporting=true"]);
    host.wait_for("web", "Run /bin/sh as init process");
    host.ask("web", FILL, "filled: ");
    let (command, output) = use_and_free(1);
    host.ask("web", &command, &output);
    let before = saved_size(&host, "web", "0");
    let goal = before.checked_sub(ByteSize::from_mib(40)).unwrap();
    let mut number = 0;
    wait_until("the guest has returned its free memory", || {
        number += 1;
        saved_size(&host, "web", &number.to_string()) < goal
    });
    host.ask("web", COMPARE, "memory is 1ntact");
}

/// macOS cannot free the pages of a snapshot that the guest has changed. They are at least empty in
/// the next snapshot.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn free_memory_of_a_restored_guest_is_not_saved() {
    let host = Host::new();
    let balloon = "--set=balloon.free_page_reporting=false";
    host.start_shell("web", &[balloon]);
    host.wait_for("web", "Run /bin/sh as init process");
    host.ask("web", FILL, "filled: ");
    let (command, output) = use_and_free(1);
    host.ask("web", &command, &output);
    host.output_of(&["snapshot", "create", "web", "0"]);
    host.output_of(&["rm", "--force", "web"]);
    host.output_of(&["snapshot", "restore", "--name=one", "--load=lazy", "0"]);
    let (command, output) = use_and_free(2);
    host.ask("one", &command, &output);
    let before = saved_size(&host, "one", "before");
    let sizes: Vec<_> = (0..6)
        .map(|_| host.output_of(&["reclaim", "one"]))
        .collect();
    let after = saved_size(&host, "one", "after");
    println!("reclaimed {sizes:?}, snapshots with {before} and {after}");
    assert!(after < before.checked_sub(ByteSize::from_mib(20)).unwrap());
    host.ask("one", COMPARE, "memory is 1ntact");
}
