//! The `ioctl` requests of `linux/vhost.h`.
#![expect(unsafe_code, reason = "the requests have no safe interface")]

use std::fs::File;
use std::io;
use std::os::fd::RawFd;

use libc::{c_int, c_ulong};
use vmm_sys_util::ioctl::{ioctl, ioctl_with_mut_ref, ioctl_with_ref};

/// `VHOST_GET_FEATURES`: reads the supported virtio features.
const GET_FEATURES: c_ulong = 0x8008_af00;

/// `VHOST_SET_FEATURES`: sets the virtio features that the guest accepted.
const SET_FEATURES: c_ulong = 0x4008_af00;

/// `VHOST_SET_OWNER`: assigns the file to this process, and starts the kernel thread.
const SET_OWNER: c_ulong = 0xaf01;

/// The maximum number of repetitions of [`SET_OWNER`].
const MAX_REPETITIONS: u32 = 10;

/// `VHOST_SET_MEM_TABLE`: sets the memory of the guest.
const SET_MEMORY: c_ulong = 0x4008_af03;

/// `VHOST_SET_VRING_NUM`: sets the size of a queue.
const SET_SIZE: c_ulong = 0x4008_af10;

/// `VHOST_SET_VRING_ADDR`: sets the addresses of the parts of a queue.
const SET_ADDRESSES: c_ulong = 0x4028_af11;

/// `VHOST_SET_VRING_BASE`: sets the position of the next chain.
const SET_POSITION: c_ulong = 0x4008_af12;

/// `VHOST_GET_VRING_BASE`: reads the position of the next chain.
const GET_POSITION: c_ulong = 0xc008_af12;

/// `VHOST_SET_VRING_KICK`: sets the event for notifications by the guest.
const SET_NOTIFICATIONS: c_ulong = 0x4008_af20;

/// `VHOST_SET_VRING_CALL`: sets the event for interrupts.
const SET_INTERRUPT: c_ulong = 0x4008_af21;

/// `VHOST_SET_VRING_ERR`: sets the event for errors.
const SET_ERROR_EVENT: c_ulong = 0x4008_af22;

/// `VHOST_SET_VRING_BUSYLOOP_TIMEOUT`: sets the time for which the driver polls a queue and its tap
/// device before it sleeps.
const SET_POLLING_TIME: c_ulong = 0x4008_af23;

/// `VHOST_NET_SET_BACKEND`: attaches a queue to a tap device, or detaches it.
const SET_BACKEND: c_ulong = 0x4008_af30;

/// The maximum number of regions in a [`MemoryTable`], which the driver supports by default.
const MAX_REGIONS: usize = 64;

/// `struct vhost_vring_state`: a queue, and a number.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub(crate) struct RingState {
    /// The number of the queue.
    pub(crate) index: u32,
    /// The size or the position.
    pub(crate) number: u32,
}

/// `struct vhost_vring_file`: a queue, and a file.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(crate) struct RingFile {
    /// The number of the queue.
    pub(crate) index: u32,
    /// The file descriptor, or -1 for none.
    pub(crate) file: RawFd,
}

/// `struct vhost_vring_addr`: the addresses of a queue in this process.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(crate) struct RingAddresses {
    /// The number of the queue.
    index: u32,
    /// Flags for the write log, which Kiln does not use.
    flags: u32,
    /// The descriptor table.
    descriptors: u64,
    /// The used ring.
    used: u64,
    /// The available ring.
    available: u64,
    /// The address of the used ring in the write log.
    log: u64,
}

impl RingAddresses {
    /// Returns the addresses of a queue without a write log.
    pub(crate) fn new(index: u32, descriptors: usize, available: usize, used: usize) -> Self {
        Self {
            index,
            flags: 0,
            descriptors: to_u64(descriptors),
            used: to_u64(used),
            available: to_u64(available),
            log: 0,
        }
    }
}

/// `struct vhost_memory_region`: a range of guest memory.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub(crate) struct MemoryRegion {
    /// The address in the guest.
    pub(crate) guest_address: u64,
    /// The size in bytes.
    pub(crate) size: u64,
    /// The address in this process.
    pub(crate) host_address: u64,
    /// Must be zero.
    pub(crate) padding: u64,
}

/// `struct vhost_memory`: the guest memory.
#[derive(Debug)]
#[repr(C)]
pub(crate) struct MemoryTable {
    /// The number of regions.
    count: u32,
    /// Must be zero.
    padding: u32,
    /// The regions, of which the first `count` are valid.
    regions: [MemoryRegion; MAX_REGIONS],
}

impl MemoryTable {
    /// Returns a table of these regions. The memory of a guest has at most three, and each pmem
    /// device adds one.
    ///
    /// Fails if there are more than [`MAX_REGIONS`]. Without one of its regions, the driver would
    /// refuse valid addresses of the guest.
    pub(crate) fn new(regions: impl Iterator<Item = MemoryRegion>) -> io::Result<Box<Self>> {
        let mut table = Box::new(Self {
            count: 0,
            padding: 0,
            regions: [MemoryRegion::default(); MAX_REGIONS],
        });
        let mut slots = table.regions.iter_mut();
        for region in regions {
            let slot = slots.next().ok_or_else(|| {
                io::Error::other(format!(
                    "the guest memory has more than {MAX_REGIONS} regions"
                ))
            })?;
            *slot = region;
            table.count = table.count.saturating_add(1);
        }
        Ok(table)
    }

    /// Returns the regions.
    #[cfg(any(test, feature = "simulation"))]
    pub(crate) fn regions(&self) -> impl Iterator<Item = &MemoryRegion> {
        let count = usize::try_from(self.count).unwrap_or(usize::MAX);
        self.regions.iter().take(count)
    }
}

/// Converts an address or a size.
pub(crate) fn to_u64(number: usize) -> u64 {
    u64::try_from(number).unwrap_or(u64::MAX)
}

/// Assigns the file to this process, and starts the kernel thread.
pub(crate) fn set_owner(file: &File) -> io::Result<()> {
    let mut repetitions = 0..MAX_REPETITIONS;
    loop {
        // SAFETY: The request has no argument, and does not access memory of this process.
        match check(unsafe { ioctl(file, SET_OWNER) }) {
            // Linux cannot create the thread while the caller has a pending signal. Since version
            // 6.4, it reports every failure to create the thread as a lack of memory. The signal is
            // no longer pending when the request returns.
            Err(error)
                if error.kind() == io::ErrorKind::OutOfMemory && repetitions.next().is_some() => {}
            result => return result,
        }
    }
}

/// Reads the supported virtio features.
pub(crate) fn features(file: &File) -> io::Result<u64> {
    let mut features = 0_u64;
    // SAFETY: The kernel writes a `u64`, for which the reference is valid.
    check(unsafe { ioctl_with_mut_ref(file, GET_FEATURES, &mut features) })?;
    Ok(features)
}

/// Sets the virtio features that the guest accepted.
pub(crate) fn set_features(file: &File, features: u64) -> io::Result<()> {
    // SAFETY: The kernel reads a `u64`, for which the reference is valid.
    check(unsafe { ioctl_with_ref(file, SET_FEATURES, &features) })
}

/// Sets the memory of the guest.
pub(crate) fn set_memory(file: &File, table: &MemoryTable) -> io::Result<()> {
    // SAFETY: The kernel reads the header and `count` regions, all of which are in the table. The
    // kernel accesses the regions like a system call of this process. `VhostNet` keeps them mapped
    // until the driver has other memory or the file is closed.
    check(unsafe { ioctl_with_ref(file, SET_MEMORY, table) })
}

/// Sets the size of a queue.
pub(crate) fn set_size(file: &File, size: RingState) -> io::Result<()> {
    // SAFETY: The kernel reads a `struct vhost_vring_state`, for which the reference is valid.
    check(unsafe { ioctl_with_ref(file, SET_SIZE, &size) })
}

/// Sets the time in microseconds for which the driver polls a queue and its tap device before it
/// sleeps.
pub(crate) fn set_polling_time(file: &File, time_us: RingState) -> io::Result<()> {
    // SAFETY: The kernel reads a `struct vhost_vring_state`, for which the reference is valid.
    check(unsafe { ioctl_with_ref(file, SET_POLLING_TIME, &time_us) })
}

/// Sets the position of the next chain in a queue.
pub(crate) fn set_position(file: &File, position: RingState) -> io::Result<()> {
    // SAFETY: The kernel reads a `struct vhost_vring_state`, for which the reference is valid.
    check(unsafe { ioctl_with_ref(file, SET_POSITION, &position) })
}

/// Reads the position of the next chain in a queue.
pub(crate) fn position(file: &File, index: u32) -> io::Result<u32> {
    let mut state = RingState { index, number: 0 };
    // SAFETY: The kernel reads and writes a `struct vhost_vring_state`, for which the reference is
    // valid.
    check(unsafe { ioctl_with_mut_ref(file, GET_POSITION, &mut state) })?;
    Ok(state.number)
}

/// Sets the addresses of the parts of a queue.
pub(crate) fn set_addresses(file: &File, addresses: &RingAddresses) -> io::Result<()> {
    // SAFETY: The kernel reads a `struct vhost_vring_addr`, for which the reference is valid. The
    // kernel accesses the queue like a system call of this process. The queue is in the guest
    // memory, which `VhostNet` keeps mapped until the file is closed.
    check(unsafe { ioctl_with_ref(file, SET_ADDRESSES, addresses) })
}

/// Sets the event for notifications by the guest.
pub(crate) fn set_notifications(file: &File, event: RingFile) -> io::Result<()> {
    set_file(file, SET_NOTIFICATIONS, event)
}

/// Sets the event for interrupts.
pub(crate) fn set_interrupt(file: &File, event: RingFile) -> io::Result<()> {
    set_file(file, SET_INTERRUPT, event)
}

/// Sets the event for errors.
pub(crate) fn set_error_event(file: &File, event: RingFile) -> io::Result<()> {
    set_file(file, SET_ERROR_EVENT, event)
}

/// Attaches a queue to a tap device, or detaches it.
pub(crate) fn set_backend(file: &File, tap: RingFile) -> io::Result<()> {
    set_file(file, SET_BACKEND, tap)
}

/// Issues a request with a file for a queue.
fn set_file(file: &File, request: c_ulong, argument: RingFile) -> io::Result<()> {
    // SAFETY: Each of these requests reads a `struct vhost_vring_file`, for which the reference is
    // valid. The kernel takes its own reference to the file.
    check(unsafe { ioctl_with_ref(file, request, &argument) })
}

/// Converts the result of a request.
fn check(result: c_int) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use super::*;

    /// A signal handler without effect.
    extern "C" fn ignore(_signal: c_int) {}

    #[test]
    #[ignore = "needs a lab host"]
    #[expect(
        clippy::as_conversions,
        reason = "the C library takes the function pointer as an integer"
    )]
    fn a_signal_does_not_prevent_the_start_of_the_thread() {
        let signal = libc::SIGUSR1;
        // SAFETY: A zeroed `sigaction` is valid, and the handler does nothing.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = ignore as extern "C" fn(c_int) as libc::sighandler_t;
            assert_eq!(
                libc::sigaction(signal, &raw const action, std::ptr::null_mut()),
                0
            );
        }
        // SAFETY: These calls have no arguments, and cannot fail.
        let (process, owner) = unsafe { (libc::getpid(), libc::gettid()) };
        let has_ended = Arc::new(AtomicBool::new(false));
        let is_over = Arc::clone(&has_ended);
        let sender = thread::spawn(move || {
            while !is_over.load(Ordering::Relaxed) {
                // SAFETY: The call does not access memory of this process.
                unsafe { libc::syscall(libc::SYS_tgkill, process, owner, signal) };
                thread::sleep(Duration::from_micros(200));
            }
        });
        let start = || {
            let file = File::options()
                .read(true)
                .write(true)
                .open(crate::device_file::VHOST_NET)?;
            set_owner(&file)
        };
        let result = (0..100).try_for_each(|_| start());
        has_ended.store(true, Ordering::Relaxed);
        sender.join().unwrap();
        result.unwrap();
    }

    #[test]
    fn a_table_contains_all_regions_or_is_refused() {
        let table = |count| MemoryTable::new((0..count).map(|_| MemoryRegion::default()));
        assert_eq!(table(MAX_REGIONS).unwrap().count, 64);
        table(MAX_REGIONS + 1).unwrap_err();
    }
}
