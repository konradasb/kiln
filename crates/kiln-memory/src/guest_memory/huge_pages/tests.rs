//! Tests of the repair of huge pages, with a real child process.
#![expect(unsafe_code, reason = "the tests fork this process")]

use std::iter;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::*;
use crate::Backing;

/// The start of the memory.
const START: GuestAddress = GuestAddress::new(0);

/// Held during a test. A child also shares the memory of all other tests that are running.
static TURN: Mutex<()> = Mutex::new(());

/// Waits until no other test in this module is running.
fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A child process that only waits. It is killed on drop.
struct WaitingChild(libc::pid_t);

impl WaitingChild {
    /// Forks this process.
    fn new() -> Self {
        // SAFETY: the child only calls `pause`, which is permitted after a fork of a process with
        // several threads.
        match unsafe { libc::fork() } {
            0 => loop {
                // SAFETY: the function has no requirements.
                unsafe { libc::pause() };
            },
            child => {
                assert!(child > 0);
                Self(child)
            }
        }
    }
}

impl Drop for WaitingChild {
    fn drop(&mut self) {
        // SAFETY: the process is a child that nothing else waits for, and no status is requested.
        unsafe {
            libc::kill(self.0, libc::SIGKILL);
            libc::waitpid(self.0, std::ptr::null_mut(), 0);
        }
    }
}

/// Returns 8 MiB of memory in huge pages, or `None` if this host does not provide them.
fn memory_in_huge_pages() -> Option<GuestMemory> {
    let range = RamRange {
        start: START,
        size: ByteSize::from_mib(8),
    };
    let memory = GuestMemory::new(&[range], Backing::Private).unwrap();
    memory.open_page_table();
    memory.touch(range).unwrap();
    let pages: Vec<_> = iter::successors(Some(START), |page| page.checked_add(HUGE_PAGE))
        .take(4)
        .collect();
    let has_huge_pages = memory.huge_pages() == pages;
    if !has_huge_pages {
        println!("skipped: this host provides no huge pages");
    }
    has_huge_pages.then_some(memory)
}

#[test]
fn a_page_is_repaired_once_no_child_shares_it() {
    let _turn = turn();
    let Some(memory) = memory_in_huge_pages() else {
        return;
    };
    let word = START.checked_add(ByteSize::from_kib(12)).unwrap();
    memory.write(word, &1_u32).unwrap();
    assert_eq!(memory.repair_huge_page(START), Repair::NotNeeded);

    // The kernel thread `khugepaged` can repair the page first, as soon as the child has ended.
    let repairs = iter::repeat_with(|| {
        let child = WaitingChild::new();
        assert_eq!(
            memory.repair_huge_page(START),
            Repair::NotYet,
            "still whole, but shared"
        );
        memory.write(word, &2_u32).unwrap();
        assert_eq!(memory.huge_pages().len(), 3);
        assert_eq!(memory.repair_huge_page(START), Repair::NotYet);
        drop(child);
        memory.repair_huge_page(START)
    });
    let repair = repairs.take(10).find(|repair| *repair != Repair::NotNeeded);
    assert_eq!(repair, Some(Repair::Done));
    assert_eq!(memory.huge_pages().len(), 4);
    assert_eq!(memory.read::<u32>(word).unwrap(), 2);
    assert_eq!(memory.repair_huge_page(START), Repair::NotNeeded);
}

#[test]
fn a_repair_adds_no_memory() {
    let _turn = turn();
    let Some(memory) = memory_in_huge_pages() else {
        return;
    };
    let returned = RamRange {
        start: START,
        size: ByteSize::from_kib(4),
    };
    // The kernel thread `khugepaged` can add the page again at any time, and repair the huge page.
    let repairs = iter::repeat_with(|| {
        memory.forget(returned).unwrap();
        memory.repair_huge_page(START)
    });
    let repair = repairs.take(10).find(|repair| *repair != Repair::NotNeeded);
    assert_eq!(repair, Some(Repair::Impossible));
    assert_eq!(memory.huge_pages().len(), 3);
    let beyond = START.checked_add(ByteSize::from_mib(8)).unwrap();
    assert_eq!(memory.repair_huge_page(beyond), Repair::Impossible);
}
