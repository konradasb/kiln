//! Shared directories that guests mount with virtio-fs.

use std::fs::{self, Permissions};
use std::io::pipe;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_spec::{OnReboot, SavedClock, ShareSpec, VmSpec, VsockSpec};
use kiln_vmm::{Action, PausedMachine, RestingMachine, RestoredDisks, Vm};
use rustix::fs::lgetxattr;
use rustix::process::{Pid, Signal, kill_process};

use crate::forks::{Console, child, confine, end};
use crate::machine::{run_script, spec_with_root};
use crate::own_process::{fork, has_run_alone};
use crate::restore::{moved, save};
use crate::scratch_file::ScratchFile;
use crate::snapshots::Directory;
use crate::vsock::ask;

/// Mounts the first shared directory in a guest without an init.
const MOUNT: &str = "busybox mount -t virtiofs share0 /mnt";

/// The time limit for operations that take milliseconds.
const PATIENCE: Duration = Duration::from_secs(60);

/// Adds a shared directory to a spec.
fn share(spec: &mut VmSpec, directory: &Directory) {
    spec.shares.push(ShareSpec {
        tag: None,
        path: directory.0.clone(),
        read_only: false,
        extended_attributes: false,
    });
    spec.name_devices();
}

/// Returns the spec of a guest whose init runs commands over vsock.
fn commanded(directory: &Directory, socket: &Path) -> VmSpec {
    let mut spec = spec_with_root();
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..Default::default()
    });
    share(&mut spec, directory);
    spec
}

/// Runs a command in a guest that must succeed. Returns its output.
#[track_caller]
fn succeed(socket: &Path, command: &str) -> String {
    let output = ask(socket, command);
    let printed = output.strip_suffix("\nexit 0\n");
    assert!(printed.is_some(), "`{command}`: {output}");
    printed.unwrap().to_owned()
}

/// Waits until a condition is met.
#[track_caller]
pub(crate) fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !condition() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

/// Returns the processes with this current directory, which are the file servers of a shared
/// directory.
fn servers_of(directory: &Path) -> Vec<Pid> {
    let processes = fs::read_dir("/proc").unwrap();
    let numbers = processes.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok());
    let is_server = |number: &i32| {
        let current: Option<PathBuf> = fs::read_link(format!("/proc/{number}/cwd")).ok();
        current.is_some_and(|current| current == directory)
    };
    numbers
        .filter(is_server)
        .filter_map(Pid::from_raw)
        .collect()
}

#[test]
#[ignore = "needs a lab host"]
fn the_guest_and_the_host_see_changes_of_each_other() {
    let directory = Directory::new("share");
    let content: Vec<u8> = (0..5_000_000_u32).flat_map(u32::to_le_bytes).collect();
    fs::write(directory.0.join("large"), &content).unwrap();
    fs::write(directory.0.join("greeting"), "hello\n").unwrap();
    let mut spec = spec_with_root();
    share(&mut spec, &directory);
    let output = run_script(
        spec,
        &format!(
            "{MOUNT} && cd /mnt && echo READ $(busybox cat greeting); \
             busybox cp large copy; busybox mkdir -p a/b; echo guest >a/b/file; \
             busybox mv a/b/file a/moved; busybox ln -s moved a/link; busybox ln a/moved a/hard; \
             busybox chmod 640 a/moved; busybox chown 12:34 a/moved; \
             echo LINK $(busybox cat a/link); echo appended >>greeting; \
             busybox truncate -s 3 a/moved; busybox rm copy; busybox cp large copy; \
             busybox rmdir a/b; echo LIST $(busybox ls a); busybox sync; \
             echo SUM $(busybox cmp large copy && echo same)"
        ),
    );
    for line in [
        "READ hello",
        "LINK guest",
        "LIST hard link moved",
        "SUM same",
    ] {
        assert!(output.contains(line), "{line}");
    }
    assert!(fs::read(directory.0.join("copy")).unwrap() == content);
    assert_eq!(
        fs::read_to_string(directory.0.join("greeting")).unwrap(),
        "hello\nappended\n"
    );
    let moved = directory.0.join("a/moved");
    assert_eq!(fs::read_to_string(&moved).unwrap(), "gue");
    let metadata = fs::metadata(&moved).unwrap();
    assert_eq!((metadata.uid(), metadata.gid()), (12, 34));
    assert_eq!((metadata.mode() & 0o7777, metadata.nlink()), (0o640, 2));
    let link = fs::read_link(directory.0.join("a/link")).unwrap();
    assert_eq!(link, Path::new("moved"));
    wait_until("the end of the file server", || {
        servers_of(&directory.0).is_empty()
    });
}

#[test]
#[ignore = "needs a lab host"]
fn parallel_transfers_keep_the_content() {
    let directory = Directory::new("share-verify");
    let mut spec = spec_with_root();
    share(&mut spec, &directory);
    let verify = "fio --filename=/mnt/file --size=24m --rw=randrw --verify=crc32c --verify_fatal=1 \
                  --bsrange=4k-256k --ioengine=libaio --iodepth=32 --output=/dev/null";
    let output = run_script(
        spec,
        &format!(
            "{MOUNT}; for direct in 0 1; do {verify} --name=direct$direct --direct=$direct \
             && echo VERIFIED $direct; done"
        ),
    );
    for line in ["VERIFIED 0", "VERIFIED 1"] {
        assert!(output.contains(line), "{output}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_has_an_overlay_file_system_on_a_shared_directory() {
    let directory = Directory::new("overlay-on-share");
    for name in ["lower/directory", "upper", "work"] {
        fs::create_dir_all(directory.0.join(name)).unwrap();
    }
    for name in ["deleted", "changed", "directory/old"] {
        fs::write(directory.0.join("lower").join(name), "lower\n").unwrap();
    }
    let mut spec = spec_with_root();
    share(&mut spec, &directory);
    spec.shares[0].extended_attributes = true;
    let mount = "busybox mount -t overlay \
                 -o lowerdir=/mnt/lower,upperdir=/mnt/upper,workdir=/mnt/work o /tmp";
    let output = run_script(
        spec,
        &format!(
            "{MOUNT} && {mount} && cd /tmp && busybox rm deleted; echo upper >>changed; \
             busybox rm -r directory; busybox mkdir directory; echo new >directory/new; \
             echo LIST $(busybox ls . directory); echo CHANGED $(busybox cat changed); \
             cd /; busybox umount /tmp; {mount} && echo AGAIN $(busybox ls /tmp/directory)"
        ),
    );
    for line in [
        "LIST .: changed directory directory: new",
        "CHANGED lower upper",
        "AGAIN new",
    ] {
        assert!(output.contains(line), "{line}: {output}");
    }
    let upper = directory.0.join("upper");
    let deleted = fs::symlink_metadata(upper.join("deleted")).unwrap();
    assert!(deleted.file_type().is_char_device() && deleted.rdev() == 0);
    // The mark that hides the directory of the lower layer has no meaning on the host.
    let name = "user.kiln.trusted.overlay.opaque";
    let mut value = [0; 8];
    let size = lgetxattr(upper.join("directory"), name, &mut value).unwrap();
    assert_eq!(value[..size], *b"y");
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_cannot_change_a_read_only_directory() {
    let directory = Directory::new("read-only-share");
    let file = directory.0.join("file");
    fs::write(&file, "host\n").unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o666)).unwrap();
    let mut spec = spec_with_root();
    share(&mut spec, &directory);
    spec.shares[0].read_only = true;
    let output = run_script(
        spec,
        &format!(
            "{MOUNT} && cd /mnt && echo READ $(busybox cat file); echo x >>file; echo x >new; \
             busybox rm file; busybox chmod 600 file; busybox mkdir directory"
        ),
    );
    assert!(output.contains("READ host"));
    assert_eq!(output.matches("Read-only file system").count(), 5);
    assert_eq!(fs::read_to_string(&file).unwrap(), "host\n");
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o666);
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
}

#[test]
#[ignore = "needs a lab host"]
fn open_files_survive_a_move_to_another_process() {
    let directory = Directory::new("moved-share");
    let socket = ScratchFile::new("moved-share-vsock");
    fs::write(directory.0.join("words"), "first\nsecond\n").unwrap();
    let spec = commanded(&directory, socket.path());
    let machine = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    succeed(socket.path(), MOUNT);
    // The shell reads one line before the move, and the next one after it.
    let reader = "(exec 3</mnt/words 4>/mnt/copy; read word <&3; echo $word >&4; echo >/mnt/ready; \
                  while [ ! -e /mnt/go ]; do busybox usleep 10000; done; \
                  read word <&3; echo $word >&4; echo >/mnt/done) >/dev/null 2>&1 &";
    succeed(socket.path(), reader);
    wait_until("the first line", || directory.0.join("ready").exists());

    let machine = moved(machine.pause().unwrap()).resume().unwrap();
    fs::write(directory.0.join("go"), "").unwrap();
    wait_until("the second line", || directory.0.join("done").exists());
    assert_eq!(
        fs::read_to_string(directory.0.join("copy")).unwrap(),
        "first\nsecond\n"
    );
    assert_eq!(
        succeed(socket.path(), "busybox cat /mnt/copy"),
        "first\nsecond\n"
    );
    drop(machine);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_mounts_a_directory_again_after_a_reboot() {
    let directory = Directory::new("rebooted-share");
    let mut spec = spec_with_root();
    share(&mut spec, &directory);
    spec.lifecycle.on_reboot = OnReboot::Restart;
    spec.boot.extra_arguments = Some(format!(
        "init=/bin/sh -- -c \"{MOUNT}; echo start >>/mnt/starts; \
         if [ $(busybox wc -l </mnt/starts) = 3 ]; then echo >/mnt/end; busybox poweroff -f; fi; \
         busybox reboot -f\""
    ));
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while vm.stop_cause().is_none() {
        assert!(Instant::now() < deadline, "the guest does not end");
        thread::sleep(Duration::from_millis(2));
        vm.take_events();
    }
    assert_eq!(vm.reboot_count(), 2);
    assert!(directory.0.join("end").exists());
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_survives_the_exit_of_its_file_server() {
    let directory = Directory::new("lost-share");
    let socket = ScratchFile::new("lost-share-vsock");
    fs::write(directory.0.join("file"), "content").unwrap();
    let spec = commanded(&directory, socket.path());
    let machine = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    succeed(socket.path(), MOUNT);
    assert_eq!(succeed(socket.path(), "busybox cat /mnt/file"), "content");
    let servers = servers_of(&directory.0);
    assert_eq!(servers.len(), 1, "{servers:?}");
    kill_process(servers[0], Signal::KILL).unwrap();
    let listing = ask(socket.path(), "busybox ls /mnt/other 2>&1");
    assert!(listing.contains("I/O error"), "{listing}");

    // A restore starts a new server, and the guest can use the directory again.
    let machine = moved_without_comparison(machine.pause().unwrap());
    let machine = machine.resume().unwrap();
    succeed(socket.path(), "busybox umount -l /mnt");
    succeed(socket.path(), "echo alive");
    drop(machine);
}

/// Moves a machine whose saved state differs from the state after the restore.
fn moved_without_comparison(machine: PausedMachine) -> PausedMachine {
    let (state, memory) = save(machine);
    let restored = RestingMachine::restore(
        serde_json::from_value(state).unwrap(),
        memory,
        RestoredDisks::default(),
        SavedClock::CatchUp,
        None,
    );
    restored.unwrap().wake()
}

#[test]
#[ignore = "needs a lab host"]
fn forks_share_the_directory_and_keep_their_open_files() {
    if has_run_alone() {
        return;
    }
    let directory = Directory::new("forked-share");
    let (mut console, files) = Console::new();
    let mut spec = spec_with_root();
    share(&mut spec, &directory);
    spec.lifecycle.forkable = true;
    // All guests write to the file that was opened before the fork.
    spec.boot.extra_arguments = Some(format!(
        "init=/bin/sh -- -c \"{MOUNT}; exec 3>>/mnt/log; while true; do echo ROUND x; \
         echo $((i = i + 1)) >&3; busybox usleep 5000; done\""
    ));
    let mut vm = Vm::new(spec, Some(files)).unwrap();
    vm.act(Action::Start).unwrap();
    for _ in 0..3 {
        console.after("ROUND ");
    }
    let (end_reader, end_writer) = pipe().unwrap();
    let (mut consoles, files): (Vec<_>, Vec<_>) = (0..2).map(|_| Console::new()).unzip();
    let (children, vm) = thread::spawn(move || {
        confine(&vm);
        let children = files.into_iter().zip(["one", "two"]);
        let children = children
            .map(|(files, name)| child(name, files, end_reader.try_clone().unwrap().into()));
        let forked = fork(&mut vm, children.collect(), Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    })
    .join()
    .unwrap();
    assert_eq!(servers_of(&directory.0).len(), 3);
    // The children depend neither on their parent nor on its server.
    drop(vm);
    for console in &mut consoles {
        for _ in 0..10 {
            console.after("ROUND ");
        }
    }
    let log = fs::read_to_string(directory.0.join("log")).unwrap();
    let mut numbers: Vec<u32> = log.lines().map(|line| line.parse().unwrap()).collect();
    let count = numbers.len();
    numbers.sort_unstable();
    numbers.dedup();
    // Both children have written the numbers after the last one before the fork.
    assert!(numbers.len() + 5 < count, "{log}");
    end(children, end_writer);
    wait_until("the end of the file servers", || {
        servers_of(&directory.0).is_empty()
    });
}

#[test]
#[ignore = "needs a lab host"]
fn only_a_directory_can_be_shared() {
    let file = ScratchFile::new("no-directory");
    let mut spec = spec_with_root();
    spec.shares.push(ShareSpec {
        tag: Some("data".to_owned()),
        path: file.path().to_owned(),
        read_only: false,
        extended_attributes: false,
    });
    let missing = PausedMachine::new(spec.clone(), None).unwrap_err();
    assert_eq!(missing.code(), ErrorCode::ShareNotServed, "{missing}");
    fs::write(file.path(), "").unwrap();
    let error = PausedMachine::new(spec, None).unwrap_err();
    assert!(error.to_string().contains("Not a directory"), "{error}");
}
