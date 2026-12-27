//! Guests whose memory consists of selected pages of the host.

use std::fs;
use std::path::{Path, PathBuf};

use kiln_error_codes::ErrorCode;
use kiln_memory::MemoryState;
use kiln_spec::{HugePages, MemoryLoad, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, SavedVm, Vm};
use serde_json::json;

use crate::balloon::size_on_disk;
use crate::incremental::{id, restore_tracked};
use crate::machine::spec_with_root;
use crate::own_process::has_run_alone;
use crate::snapshots::{Directory, outcome, restore, restore_with, save_paused};
use crate::vsock::ask;

/// Returns a guest that runs commands, with memory of this size and these pages.
fn spec_with_pages(files: &Directory, size: ByteSize, huge_pages: HugePages) -> (VmSpec, PathBuf) {
    let socket = files.0.join("socket");
    let mut spec = spec_with_root();
    spec.memory.size = size;
    spec.memory.huge_pages = huge_pages;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    (spec, socket)
}

/// Returns a value about the mapping of this size in this process, whose size must be unique.
pub(crate) fn mapping(size: ByteSize, name: &str) -> ByteSize {
    value_of_mapping(size, name, |_| true)
}

/// Like [`mapping`], but only for a mapping in reserved pages.
fn reserved_mapping(size: ByteSize, name: &str) -> ByteSize {
    value_of_mapping(size, name, is_in_reserved_pages)
}

/// Returns a value about the first mapping of this size for which a condition is true.
#[track_caller]
fn value_of_mapping(size: ByteSize, name: &str, is_chosen: fn(&str) -> bool) -> ByteSize {
    let mappings = mappings(size);
    let chosen = mappings.iter().find(|mapping| is_chosen(mapping));
    let maps = fs::read_to_string("/proc/self/maps").unwrap();
    assert!(chosen.is_some(), "no mapping of {size} in\n{maps}");
    value(chosen.unwrap(), name).unwrap().min(size)
}

/// Returns the values of all mappings of this size, as text.
///
/// Linux can merge a small adjacent mapping, such as a buffer of the C library, into that of the
/// guest memory. The size may therefore be slightly larger, and a larger value is reduced to the
/// size. The guest of another test can also reach this size with an adjacent thread stack.
fn mappings(size: ByteSize) -> Vec<String> {
    let maps = fs::read_to_string("/proc/self/smaps").unwrap();
    let largest = size.checked_add(ByteSize::from_mib(1)).unwrap();
    let mappings = maps.split("\nSize:").skip(1);
    let mappings = mappings.map(|mapping| format!("Size:{mapping}"));
    let has_size = |mapping: &String| {
        value(mapping, "Size").is_some_and(|found| found >= size && found < largest)
    };
    mappings.filter(has_size).collect()
}

/// Returns a value of a mapping.
fn value(mapping: &str, name: &str) -> Option<ByteSize> {
    mapping.lines().find_map(|line| {
        let number = line.strip_prefix(name)?.strip_prefix(':')?;
        let number = number.trim().strip_suffix(" kB")?;
        Some(ByteSize::from_kib(number.parse().unwrap()))
    })
}

/// Returns whether a mapping consists of reserved pages of 2 MiB.
fn is_in_reserved_pages(mapping: &str) -> bool {
    value(mapping, "KernelPageSize") == Some(ByteSize::from_mib(2))
}

/// Checks that a guest runs and has its files in memory.
#[track_caller]
fn check_guest(socket: &Path) {
    assert_eq!(ask(socket, "cat /tmp/file"), "kept\n\nexit 0\n");
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_runs_in_reserved_pages() {
    let files = Directory::new("reserved-pages");
    let size = ByteSize::from_mib(258);
    let (spec, socket) = spec_with_pages(&files, size, HugePages::Reserved2Mib);
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    // The files are loaded again for the second start.
    ask(&socket, "echo lost >/tmp/file");
    vm.kill();
    vm.act(Action::Start).unwrap();
    assert_eq!(ask(&socket, "cat /tmp/file 2>/dev/null"), "\nexit 1\n");
    ask(&socket, "echo kept >/tmp/file");
    let used = reserved_mapping(size, "Private_Hugetlb");
    assert!(used > ByteSize::from_mib(20) && used < size, "{used}");

    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "reserved-pages-saved");
    vm.kill();
    drop(vm);
    let remaining = mappings(size);
    let remaining = remaining
        .iter()
        .find(|mapping| is_in_reserved_pages(mapping));
    assert_eq!(remaining, None, "the next VM may need the same pages");
    // The kernel cannot map the file in reserved pages, so all content is read first.
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    assert_eq!(vm.memory_state(), Some(MemoryState::Resident));
    assert!(reserved_mapping(size, "Rss") <= size);
    vm.act(Action::Resume).unwrap();
    check_guest(&socket);
    vm.kill();
    drop(vm);

    // A host without reserved pages can restore the snapshot too.
    let transparent = json!({ "memory": { "huge_pages": "transparent" } });
    let mut vm = restore_with(&saved, transparent).unwrap();
    assert_eq!(vm.memory_state(), Some(MemoryState::Mapped));
    vm.act(Action::Resume).unwrap();
    check_guest(&socket);
    vm.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_guest_in_reserved_pages_is_saved_incrementally() {
    let files = Directory::new("reserved-increments");
    let size = ByteSize::from_mib(266);
    let (mut spec, socket) = spec_with_pages(&files, size, HugePages::Reserved2Mib);
    spec.memory.track_changes = true;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ask(&socket, "echo first >/tmp/first");
    let full = Directory::new("reserved-increments-full");
    vm.save(full.files()).unwrap();
    outcome(&mut vm).unwrap();
    // KVM records each written page of 4 KiB, although the pages of the host are larger.
    ask(&socket, "echo kept >/tmp/file");
    let increment = Directory::new("reserved-increments-second");
    vm.save(increment.incremental_files(id(&full))).unwrap();
    outcome(&mut vm).unwrap();
    assert!(size_on_disk(&increment) < ByteSize::from_mib(16));
    vm.kill();
    drop(vm);

    let saved = SavedVm::open(&increment.0).unwrap();
    let saved = saved.with_parents(vec![full.0.clone()]);
    let mut vm = restore_tracked(saved, &MemoryLoad::Lazy.into());
    vm.act(Action::Resume).unwrap();
    check_guest(&socket);
    assert_eq!(ask(&socket, "cat /tmp/first"), "first\n\nexit 0\n");
    vm.kill();
}

#[test]
#[ignore = "needs a lab host"]
fn the_memory_of_a_booted_guest_consists_of_huge_pages() {
    // Linux can merge the memory of two guests of one process into a single mapping.
    if has_run_alone() {
        return;
    }
    let files = Directory::new("transparent");
    let size = ByteSize::from_mib(256);
    let (spec, socket) = spec_with_pages(&files, size, HugePages::Transparent);
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ask(&socket, "echo kept >/tmp/file");
    let [resident, huge] = ["Rss", "AnonHugePages"].map(|name| mapping(size, name));
    // The first block of the memory can contain small pages.
    let small = resident.checked_sub(huge).unwrap();
    assert!(small < ByteSize::from_mib(4), "{resident}, {huge}");
}

#[test]
#[ignore = "needs a lab host"]
fn prefaulted_memory_is_resident_at_the_start() {
    // Linux can merge the memory of two guests of one process into a single mapping.
    if has_run_alone() {
        return;
    }
    for (mebibytes, huge_pages) in [
        (260, HugePages::Transparent),
        (262, HugePages::Off),
        (264, HugePages::Reserved2Mib),
    ] {
        let files = Directory::new(&format!("prefault-{mebibytes}"));
        let size = ByteSize::from_mib(mebibytes);
        let (mut spec, socket) = spec_with_pages(&files, size, huge_pages);
        spec.memory.prefault = true;
        let resident = if huge_pages == HugePages::Reserved2Mib {
            "Private_Hugetlb"
        } else {
            "Rss"
        };
        let mut vm = Vm::new(spec, None).unwrap();
        // The second start allocates the memory again.
        for _ in 0..2 {
            vm.kill();
            vm.act(Action::Start).unwrap();
            assert_eq!(mapping(size, resident), size);
        }
        if huge_pages == HugePages::Off {
            assert_eq!(mapping(size, "AnonHugePages"), ByteSize::ZERO);
        }
        ask(&socket, "echo kept >/tmp/file");
        vm.act(Action::Pause).unwrap();
        let saved = save_paused(&mut vm, &format!("prefault-{mebibytes}-saved"));
        vm.kill();
        drop(vm);

        let mut vm = restore(&saved, MemoryLoad::Lazy);
        assert_eq!(vm.memory_state(), Some(MemoryState::Resident));
        assert_eq!(mapping(size, resident), size);
        vm.act(Action::Resume).unwrap();
        check_guest(&socket);
        vm.kill();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn too_few_reserved_pages_have_a_precise_error() {
    let files = Directory::new("few-pages");
    let size = ByteSize::from_gib(1 << 10);
    let (spec, _) = spec_with_pages(&files, size, HugePages::Reserved2Mib);
    let error = Vm::new(spec, None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::HostExhausted);
    let expected = "the host has too few free huge pages of 2MiB for ";
    assert!(error.to_string().starts_with(expected), "{error}");
    let fix = error.fix().unwrap();
    assert!(fix.contains("hugepages-2048kB/nr_hugepages"), "{fix}");
}
