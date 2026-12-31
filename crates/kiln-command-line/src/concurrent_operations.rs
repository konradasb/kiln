//! The same operation on many VMs at once.
//!
//! A command for several VMs mostly waits: for the response of a VM process, or for the host
//! kernel, which needs tens of milliseconds to release the resources of a VM. In sequence, the
//! removal of 300 VMs would take 9 s.

use std::panic;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, Builder};

/// The maximum number of VMs that a command changes at the same time.
const MAX_THREADS: usize = 32;

/// Applies `operation` to each item in several threads, and returns the results in the order of the
/// items. A single item needs no thread.
///
/// The threads inherit the blocked signals of this thread.
pub(crate) fn for_all<T: Sync, R: Send>(items: &[T], operation: impl Fn(&T) -> R + Sync) -> Vec<R> {
    for_all_within(MAX_THREADS, items, operation)
}

/// Does the same as [`for_all`], but for all items at the same time. The operation should mostly
/// sleep.
pub(crate) fn for_all_at_once<T: Sync, R: Send>(
    items: &[T],
    operation: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    for_all_within(items.len(), items, operation)
}

/// Applies `operation` to each item in up to `max_threads` threads.
fn for_all_within<T: Sync, R: Send>(
    max_threads: usize,
    items: &[T],
    operation: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    if let [item] = items {
        return vec![operation(item)];
    }
    let next = AtomicUsize::new(0);
    let work = || {
        let positions = std::iter::repeat_with(|| next.fetch_add(1, Ordering::Relaxed));
        let items = positions.map_while(|position| Some((position, items.get(position)?)));
        items
            .map(|(position, item)| (position, operation(item)))
            .collect::<Vec<_>>()
    };
    let mut results = thread::scope(|scope| {
        // This thread works too. If the host refuses further threads, the others do their work.
        let threads: Vec<_> = (1..items.len().min(max_threads))
            .map_while(|_| Builder::new().spawn_scoped(scope, work).ok())
            .collect();
        let mut results = work();
        for thread in threads {
            let others = thread.join();
            results.extend(others.unwrap_or_else(|panic| panic::resume_unwind(panic)));
        }
        results
    });
    results.sort_unstable_by_key(|(position, _)| *position);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::{MAX_THREADS, for_all, for_all_at_once};

    #[test]
    fn results_have_the_order_of_the_items() {
        let items: Vec<usize> = (0..1000).collect();
        let doubled: Vec<usize> = items.iter().map(|item| item * 2).collect();
        assert_eq!(for_all(&items, |item| item * 2), doubled);
        assert_eq!(for_all(&[7], |item| item * 2), [14]);
        let none: [usize; 0] = [];
        assert_eq!(for_all(&none, |item| *item), none);
    }

    #[test]
    fn operations_run_at_the_same_time() {
        // Each operation waits until all of them have started.
        let barrier = Barrier::new(MAX_THREADS);
        for_all(&[(); MAX_THREADS], |()| barrier.wait());
        let barrier = Barrier::new(MAX_THREADS + 1);
        for_all_at_once(&[(); MAX_THREADS + 1], |()| barrier.wait());
    }
}
