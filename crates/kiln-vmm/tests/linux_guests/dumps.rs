//! Crash dumps of running and paused guests.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, pipe};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use kiln_core_file::{kernel_note, kernel_release};
use kiln_spec::MemoryLoad;
use kiln_vmm::{Action, DumpTarget, Saved, SavedDump, SavedVm, SnapshotError, Vm, VmState};

use crate::incremental::{id, restore_tracked, save};
use crate::lazy_restore::vm_with_file;
use crate::scratch_file::ScratchFile;
use crate::snapshots::save_paused;
use crate::vsock::ask;

/// The time limit for a dump.
const DEADLINE: Duration = Duration::from_secs(60);

/// The start of the addresses of the kernel, on both architectures.
const KERNEL_ADDRESSES: usize = 0xffff << 48;

/// The size of a page.
const PAGE: usize = 4096;

/// A core file, as a debugger reads it.
pub(crate) struct CoreFile(pub(crate) Vec<u8>);

impl CoreFile {
    /// Returns the number of `SIZE` bytes at this position.
    fn number<const SIZE: usize>(&self, position: usize) -> usize {
        let mut bytes = [0; 8];
        bytes[..SIZE].copy_from_slice(&self.0[position..position + SIZE]);
        usize::from_le_bytes(bytes)
    }

    /// Returns the position, the address, the size in the file and the size in memory of each
    /// segment of this type.
    fn segments(&self, kind: usize) -> Vec<[usize; 4]> {
        assert_eq!(&self.0[..4], b"\x7fELF");
        let table = self.number::<8>(32);
        let entries = (0..self.number::<2>(56)).map(|index| table + index * 56);
        let entries = entries.filter(|entry| self.number::<4>(*entry) == kind);
        entries
            .map(|entry| [8, 24, 32, 40].map(|offset| self.number::<8>(entry + offset)))
            .collect()
    }

    /// Returns all pages of the memory that are not zero, by their address.
    pub(crate) fn pages(&self) -> BTreeMap<usize, &[u8]> {
        let segments = self.segments(1).into_iter();
        let pages = segments.flat_map(|[position, address, size, _]| {
            let pages = self.0[position..position + size].chunks(PAGE).enumerate();
            pages.map(move |(index, page)| (address + index * PAGE, page))
        });
        pages
            .filter(|(_, page)| page.iter().any(|byte| *byte != 0))
            .collect()
    }

    /// Returns the release of the kernel and the program counter of each vCPU.
    pub(crate) fn notes(&self) -> (Option<String>, Vec<usize>) {
        let [[position, _, size, _]] = self.segments(4)[..] else {
            unreachable!("a core file has one segment with notes")
        };
        let (mut next, end) = (position, position + size);
        let mut counters = Vec::new();
        while self.number::<4>(next) == b"CORE\0".len() {
            let registers = next + 12 + 8 + 112;
            let index = if cfg!(target_arch = "x86_64") { 16 } else { 32 };
            counters.push(self.number::<8>(registers + index * 8));
            next += 12 + 8 + self.number::<4>(next + 4);
        }
        let release = kernel_note(&self.0[next..end]).and_then(kernel_release);
        (release, counters)
    }
}

/// Waits until a dump is complete.
fn outcome(vm: &mut Vm) -> Result<SavedDump, SnapshotError> {
    let started = Instant::now();
    loop {
        vm.take_events();
        match vm.take_snapshot_outcome() {
            Some(Ok(Saved::Dump(dump))) => return Ok(dump),
            Some(Err(error)) => return Err(error),
            Some(saved) => unreachable!("{saved:?}"),
            None => assert!(started.elapsed() < DEADLINE, "the dump is not written"),
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Writes a dump to a new file.
pub(crate) fn dump(vm: &mut Vm, path: &Path) -> (CoreFile, SavedDump) {
    let started = Instant::now();
    vm.save(DumpTarget::File(File::create(path).unwrap()))
        .unwrap();
    let dump = outcome(vm).unwrap();
    let blocks = fs::metadata(path).unwrap().blocks();
    println!("{} KiB in {:?}", blocks / 2, started.elapsed());
    (CoreFile(fs::read(path).unwrap()), dump)
}

#[test]
#[ignore = "needs a lab host"]
fn a_dump_contains_the_memory_and_the_registers() {
    let files = ["dump-socket", "dump-disk", "dump-running", "dump-paused"];
    let [socket, disk, running, paused] = files.map(ScratchFile::new);
    fs::write(disk.path(), [0; 512]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    vm.act(Action::Resume).unwrap();
    let release = ask(
        socket.path(),
        "echo 'a text for the dump' >/tmp/text; uname -r",
    );
    let release = release.lines().next().map(str::to_owned);

    let (core, description) = dump(&mut vm, running.path());
    assert_eq!(vm.state(), VmState::Running);
    assert_eq!(description.kernel, release);
    let (kernel, counters) = core.notes();
    assert_eq!(kernel, release);
    assert_eq!(counters.len(), 2);
    let pages = core.pages();
    let text = b"a text for the dump\n";
    assert!(pages.values().any(|page| page.starts_with(text)));
    ask(socket.path(), "true");

    // An idle guest waits in its kernel.
    thread::sleep(Duration::from_millis(100));
    vm.act(Action::Pause).unwrap();
    let (core, _) = dump(&mut vm, paused.path());
    assert_eq!(vm.state(), VmState::Paused);
    let (kernel, counters) = core.notes();
    assert!(counters.iter().all(|counter| *counter >= KERNEL_ADDRESSES));

    // A stream has the same content, in another layout.
    let (mut reader, writer) = pipe().unwrap();
    let target = DumpTarget::Stream {
        output: OwnedFd::from(writer).into(),
        preamble: b"before".to_vec(),
    };
    let started = Instant::now();
    vm.save(target).unwrap();
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).map(|_| bytes)
    });
    assert_eq!(outcome(&mut vm).unwrap().kernel, release);
    let mut bytes = reader.join().unwrap().unwrap();
    println!(
        "a stream of {} KiB in {:?}",
        bytes.len() / 1024,
        started.elapsed()
    );
    let streamed = CoreFile(bytes.split_off(b"before".len()));
    assert_eq!(streamed.notes(), (kernel, counters));
    let (one, other) = (core.pages(), streamed.pages());
    // KVM writes the time to one page, and vsock the reset of its connections to another. Either
    // can have been a page of zeros before, which is not in the map.
    let addresses: BTreeSet<_> = one.keys().chain(other.keys()).collect();
    let differences = addresses
        .into_iter()
        .filter(|address| one.get(address) != other.get(address));
    let differences: Vec<_> = differences.collect();
    assert!(differences.len() <= 2, "{differences:x?}");
    let segments = streamed.segments(1);
    assert!(segments.iter().all(|[position, ..]| position % PAGE == 0));
}

#[test]
#[ignore = "needs a lab host"]
fn a_dump_does_not_affect_incremental_snapshots() {
    let files = ["dumped-socket", "dumped-disk", "dumped-core"];
    let [socket, disk, core] = files.map(ScratchFile::new);
    fs::write(disk.path(), [0; 512]).unwrap();
    let (mut vm, _) = vm_with_file(socket.path(), disk.path());
    let full = save_paused(&mut vm, "dumped-full");
    drop(vm);
    let mut vm = restore_tracked(SavedVm::open(&full.0).unwrap(), &MemoryLoad::Lazy.into());
    vm.act(Action::Resume).unwrap();
    ask(socket.path(), "echo before the dump >/tmp/before");
    dump(&mut vm, core.path());
    ask(socket.path(), "echo after the dump >/tmp/after");
    vm.act(Action::Pause).unwrap();
    let (increment, _) = save(&mut vm, "dumped-increment", id(&full));
    drop(vm);

    let saved = SavedVm::open(&increment.0).unwrap();
    let saved = saved.with_parents(vec![full.0.clone()]);
    let mut vm = restore_tracked(saved, &MemoryLoad::Lazy.into());
    vm.act(Action::Resume).unwrap();
    let texts = ask(socket.path(), "cat /tmp/before /tmp/after");
    assert_eq!(texts, "before the dump\nafter the dump\n\nexit 0\n");
}
