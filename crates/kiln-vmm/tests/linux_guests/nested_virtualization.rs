//! Guests that run VMs themselves, with Kiln as the VMM in the guest.

use std::path::Path;
use std::thread;
use std::time::Instant;

use kiln_lab_files::{kiln_program, lab_root_disk};
use kiln_spec::{MemoryLoad, SerialOutput, ShareSpec, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, SavedVm, Vm};

use crate::incremental::{id, restore_tracked, save};
use crate::lazy_restore::DEADLINE;
use crate::machine::spec_with_root;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{restore, save_paused};
use crate::vsock::ask;

/// Mounts the directories with the program `kiln` and with the files of the guest.
const MOUNT: &str = "busybox mkdir -p /tmp/programs /tmp/guest && \
                     busybox mount -t virtiofs share0 /tmp/programs && \
                     busybox mount -t virtiofs share1 /tmp/guest";

/// The start of a nested VM with a script as its init.
const RUN: &str = "HOME=/tmp XDG_RUNTIME_DIR=/tmp /tmp/programs/kiln run --memory 64MiB \
                   --kernel /tmp/guest/vmlinux-x86_64 \
                   --disk path=/tmp/guest/rootfs-x86_64.ext4,read_only=true";

/// The arguments for the kernel of the nested guest. It prints the checksum of a file in its memory
/// repeatedly, with a number. The backslashes are for the shell that starts the VM.
const COUNTING: &str = "console=ttyS0 quiet reboot=k panic=-1 root=/dev/vda ro init=/bin/sh -- -c \
                        \\\"busybox mount -t tmpfs t /tmp; \
                        busybox dd if=/dev/urandom of=/tmp/file bs=1M count=8 2>/dev/null; \
                        n=0; while true; do n=\\$((n+1)); \
                        echo SUM \\$n \\$(busybox md5sum /tmp/file); done\\\"";

/// The number of attempts to start the nested guest.
const NESTED_STARTS: usize = 5;

/// Returns the spec of a guest that has the files for a nested VM, and runs commands over vsock.
fn outer(socket: &Path) -> VmSpec {
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(512);
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..VsockSpec::default()
    });
    for file in [kiln_program(), lab_root_disk()] {
        spec.shares.push(ShareSpec {
            tag: None,
            path: file.parent().unwrap().to_owned(),
            read_only: true,
            extended_attributes: false,
        });
    }
    spec.name_devices();
    spec
}

/// Starts a VM.
fn start(spec: VmSpec) -> Vm {
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    vm
}

/// Kills a VM, which frees its socket for the next one.
fn end(mut vm: Vm) {
    vm.kill();
}

/// Starts the nested guest and waits for its first checksums. Returns the last number.
///
/// On some Intel hosts of GitHub, a guest at this level of nesting computes wrong checksums while it
/// boots, and reports a damaged file system. The same happens to Firecracker in Cloud Hypervisor. As
/// the tests cannot prevent this, they start such a guest again. After the boot, every wrong
/// checksum is a failure.
#[track_caller]
fn start_nested(socket: &Path) -> u32 {
    let nested = format!(
        "{RUN} --set boot.arguments=\"{COUNTING}\" >/tmp/output 2>&1 </dev/null & echo started"
    );
    let mut starts = 0;
    loop {
        ask(socket, &nested);
        starts += 1;
        let deadline = Instant::now() + DEADLINE;
        let output = loop {
            let output = ask(socket, "busybox cat /tmp/output");
            if output.contains("SUM ") {
                return wait_for_sums(socket, 0);
            }
            if output.contains("EXT4-fs error") {
                break output;
            }
            assert!(Instant::now() < deadline, "no sum:\n{output}");
            thread::sleep(DEADLINE / 600);
        };
        assert!(starts < NESTED_STARTS, "damaged {starts} times:\n{output}");
        println!("the nested guest is started again:\n{output}");
        ask(socket, "busybox killall kiln; busybox sleep 1");
    }
}

/// Waits until the nested guest has printed further checksums. All checksums must be the same.
/// Returns the last number.
#[track_caller]
fn wait_for_sums(socket: &Path, after: u32) -> u32 {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let output = ask(socket, "busybox cat /tmp/output");
        // The last line can be incomplete.
        let (lines, _) = output.rsplit_once("\r\n").unwrap_or_default();
        let sums = lines.lines().filter_map(|line| line.strip_prefix("SUM "));
        let sums: Vec<_> = sums.filter_map(|sum| sum.split_once(' ')).collect();
        assert!(
            sums.windows(2).all(|pair| pair[0].1 == pair[1].1),
            "{output}"
        );
        let last = sums.last().map_or(0, |(number, _)| number.parse().unwrap());
        if last > after + 3 {
            return last;
        }
        assert!(Instant::now() < deadline, "no sum after {after}:\n{output}");
        thread::sleep(DEADLINE / 600);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_runs_vms_only_on_request() {
    let socket = ScratchFile::new("nested-request");
    let socket = socket.path();
    let request = format!("{RUN} --set cpu.nested_virtualization=true 2>&1");
    for (is_requested, arguments, expected) in [
        (false, "", "KILN-E0102"),
        (true, " kvm_intel.nested=0 kvm_amd.nested=0", "KILN-E0419"),
    ] {
        let mut spec = outer(socket);
        spec.cpu.nested_virtualization = is_requested;
        let extra = spec.boot.extra_arguments.as_mut().unwrap();
        extra.push_str(arguments);
        let vm = start(spec);
        let flags = ask(socket, "busybox grep -c -w -E 'vmx|svm' /proc/cpuinfo");
        assert_eq!(flags.starts_with('0'), !is_requested, "{flags}");
        ask(socket, MOUNT);
        let output = ask(socket, &request);
        assert!(output.contains(expected), "{output}");
        end(vm);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_nested_guest_continues_after_a_restore() {
    let socket = ScratchFile::new("nested-restore");
    let socket = socket.path();
    let mut spec = outer(socket);
    spec.cpu.nested_virtualization = true;
    let mut vm = start(spec);
    ask(socket, MOUNT);
    let mut count = start_nested(socket);

    vm.act(Action::Pause).unwrap();
    let full = save_paused(&mut vm, "nested-full");
    end(vm);
    let mut vm = restore(&full, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    count = wait_for_sums(socket, count);
    end(vm);

    // The nested guest writes to its memory through a second set of page tables. The changes must
    // be complete.
    let saved = SavedVm::open(&full.0).unwrap();
    let mut vm = restore_tracked(saved, &MemoryLoad::Eager.into());
    vm.act(Action::Resume).unwrap();
    count = wait_for_sums(socket, count);
    vm.act(Action::Pause).unwrap();
    let (increment, _) = save(&mut vm, "nested-increment", id(&full));
    end(vm);
    let saved = SavedVm::open(&increment.0).unwrap();
    let mut vm = restore_tracked(
        saved.with_parents(vec![full.0.clone()]),
        &MemoryLoad::Eager.into(),
    );
    vm.act(Action::Resume).unwrap();
    wait_for_sums(socket, count);
    end(vm);
}
