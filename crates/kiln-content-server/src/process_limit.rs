//! The limit of connections for each process.
//!
//! Each connection uses open files of the server. One VM process could therefore use all that the
//! server can open, and then neither new connections nor fetches of other VMs would succeed. A
//! limit for all connections together would not help, because one process could use it up too.

use std::collections::HashMap;
use std::io;
use std::os::fd::OwnedFd;
use std::sync::Mutex;

use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

use crate::lock;

/// The ID of a process that is not visible in the PID namespace of the server.
const INVISIBLE: i32 = 0;

/// The number of connections of each process.
#[derive(Debug)]
pub(crate) struct ProcessLimit {
    /// The maximum number.
    limit: usize,
    /// The numbers by process ID. None of them is zero.
    counts: Mutex<HashMap<i32, usize>>,
}

/// A counted connection. It is no longer counted after the drop.
#[derive(Debug)]
pub(crate) struct Admission<'limit> {
    /// The number of connections of each process.
    limit: &'limit ProcessLimit,
    /// The ID of the process.
    process: i32,
}

impl ProcessLimit {
    /// Allows each process this number of connections.
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            counts: Mutex::default(),
        }
    }

    /// Counts a connection for the process that created it. Returns `None` if the process has
    /// reached the limit.
    pub(crate) fn admit(&self, connection: &OwnedFd) -> io::Result<Option<Admission<'_>>> {
        // `rustix` has no value for the ID of an invisible process.
        let process = getsockopt(connection, PeerCredentials)?.pid();
        Ok(self.admit_process(process))
    }

    /// Counts a connection for the process with this ID. Invisible processes have no limit, because
    /// their VMs would share it.
    fn admit_process(&self, process: i32) -> Option<Admission<'_>> {
        if process != INVISIBLE {
            let mut counts = lock(&self.counts);
            let count = counts.get(&process).copied().unwrap_or_default();
            if count >= self.limit {
                return None;
            }
            counts.insert(process, count.saturating_add(1));
        }
        Some(Admission {
            limit: self,
            process,
        })
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        let mut counts = lock(&self.limit.counts);
        if let Some(count) = counts.get_mut(&self.process) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.process);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_has_its_own_limit() {
        let limit = ProcessLimit::new(2);
        let first = limit.admit_process(7).unwrap();
        let second = limit.admit_process(7).unwrap();
        assert!(limit.admit_process(7).is_none());
        let other = limit.admit_process(8).unwrap();
        drop(first);
        let third = limit.admit_process(7).unwrap();
        assert!(limit.admit_process(7).is_none());
        drop((second, third, other));
        assert!(lock(&limit.counts).is_empty());
    }

    #[test]
    fn invisible_processes_have_no_limit() {
        let limit = ProcessLimit::new(1);
        let admissions = [(); 3].map(|()| limit.admit_process(INVISIBLE));
        assert!(admissions.iter().all(Option::is_some));
    }
}
