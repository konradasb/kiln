//! Sync of two files at the same time, or of one file while the thread does other work.
//!
//! Each sync ends with a flush of the disk's write cache, which takes milliseconds. Linux combines
//! the flushes of concurrent syncs, but `fsync` blocks its thread. A confined thread can neither
//! start another thread nor create an `io_uring`, whose requests bypass the system call filter.
//!
//! The older asynchronous I/O interface of Linux can also sync a file in the background. Its
//! requests act only on files that are already open. Its queue is created for the first sync, so a
//! VM without snapshots needs no memory for it.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::ptr::{self, from_mut};
use std::time::Duration;

/// The operation code of a sync of the data and metadata of a file, `IOCB_CMD_FSYNC`.
const SYNC: u16 = 2;

/// The interval of the other work during a sync.
const INTERVAL: Duration = Duration::from_millis(50);

/// A request in the format of the kernel, `struct iocb`.
#[repr(C)]
#[derive(Default)]
struct Request {
    /// A value that the kernel copies to the completion.
    user_data: u64,
    /// Written by the kernel.
    key: u32,
    /// Flags for reads and writes.
    transfer_flags: u32,
    /// The operation code.
    operation: u16,
    /// The priority of a read or write.
    priority: i16,
    /// The file descriptor.
    file: u32,
    /// The buffer address, length and file position of a read or write, and a reserved field.
    transfer: [u64; 4],
    /// Flags for the notification.
    flags: u32,
    /// The event file for the notification.
    event_file: u32,
}

/// A completion in the format of the kernel, `struct io_event`.
#[repr(C)]
#[derive(Default)]
struct Completion {
    /// The value from the request.
    user_data: u64,
    /// The address of the request.
    request: u64,
    /// Zero, or a negated error number.
    result: i64,
    /// A second result, which a sync does not use.
    second_result: i64,
}

/// A queue for one sync that the kernel performs in the background.
#[derive(Debug)]
struct Queue {
    /// The kernel's handle of the queue.
    handle: libc::c_ulong,
}

impl Queue {
    /// Creates an empty queue.
    ///
    /// # Errors
    ///
    /// Fails if the host does not support or permit asynchronous I/O, or if all of its queues are
    /// in use.
    fn new() -> io::Result<Self> {
        let mut handle: libc::c_ulong = 0;
        // SAFETY: the kernel writes the handle to `handle`, which is valid for the write.
        successful(unsafe { libc::syscall(libc::SYS_io_setup, 1_u32, from_mut(&mut handle)) })?;
        Ok(Self { handle })
    }

    /// Starts to sync a file.
    fn begin(&self, file: &File) -> io::Result<()> {
        let mut request = Request {
            operation: SYNC,
            file: file.as_raw_fd().cast_unsigned(),
            ..Request::default()
        };
        let mut requests = [from_mut(&mut request)];
        let list = requests.as_mut_ptr();
        // SAFETY: the list contains one valid pointer to a request. The kernel accesses both only
        // during the call. A sync has no buffer, and the kernel holds its own reference to the
        // file.
        match unsafe { libc::syscall(libc::SYS_io_submit, self.handle, 1_i64, list) } {
            1 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Waits for the end of the sync, and returns its result. Calls `work` at intervals until then,
    /// if there is any.
    fn finish(&self, mut work: Option<&mut dyn FnMut()>) -> io::Result<()> {
        let mut completion = Completion::default();
        loop {
            let mut interval = libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::c_long::from(INTERVAL.subsec_nanos().cast_signed()),
            };
            let limit = match &mut work {
                Some(work) => {
                    work();
                    from_mut(&mut interval)
                }
                None => ptr::null_mut(),
            };
            let place = from_mut(&mut completion);
            // SAFETY: the kernel writes at most one completion to `completion`, which is valid for
            // the write. `limit` is null, which means no time limit, or refers to `interval`.
            let received = unsafe {
                libc::syscall(
                    libc::SYS_io_getevents,
                    self.handle,
                    1_i64,
                    1_i64,
                    place,
                    limit,
                )
            };
            match received {
                // The interval has passed.
                0 => {}
                1.. => break,
                _ => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }
        let Ok(number) = i32::try_from(completion.result.saturating_neg()) else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if number == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(number))
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        // SAFETY: the queue exists, and is not used after this call. The call waits for its
        // request.
        unsafe { libc::syscall(libc::SYS_io_destroy, self.handle) };
    }
}

/// Syncs files in the background.
///
/// The value is created without a system call. After the first sync, its drop takes about 40 ms,
/// because the kernel then waits until no CPU uses the queue. Drop it when nothing waits for the
/// thread.
#[derive(Debug, Default)]
pub struct JointSync {
    /// The queue, after the first sync.
    queue: Option<Queue>,
}

impl JointSync {
    /// Syncs both files, and returns both results. If the host cannot sync a file in the
    /// background, this method syncs one file after the other.
    pub fn sync(&mut self, first: &File, second: &File) -> [io::Result<()>; 2] {
        match self.begin(second) {
            Ok(queue) => [kiln_file_sync::sync_all(first), queue.finish(None)],
            Err(error) => {
                log::debug!("cannot sync a file in the background: {error}");
                [
                    kiln_file_sync::sync_all(first),
                    kiln_file_sync::sync_all(second),
                ]
            }
        }
    }

    /// Syncs a file, and calls `work` about every 50 ms until the end. If the host cannot sync a
    /// file in the background, the first call is the only one.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot write the file.
    pub fn sync_during(&mut self, file: &File, work: &mut dyn FnMut()) -> io::Result<()> {
        match self.begin(file) {
            Ok(queue) => queue.finish(Some(work)),
            Err(error) => {
                log::debug!("cannot sync a file in the background: {error}");
                work();
                kiln_file_sync::sync_all(file)
            }
        }
    }

    /// Starts to sync a file in the background.
    fn begin(&mut self, file: &File) -> io::Result<&Queue> {
        let queue = match self.queue.take() {
            Some(queue) => queue,
            None => Queue::new()?,
        };
        let queue = self.queue.insert(queue);
        queue.begin(file)?;
        Ok(queue)
    }
}

/// Converts the return value of a system call.
fn successful(returned: libc::c_long) -> io::Result<()> {
    if returned < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::OpenOptionsExt;

    use super::*;

    /// Returns a file without a name, with unwritten data.
    fn file() -> File {
        let mut options = File::options();
        let options = options.write(true).custom_flags(libc::O_TMPFILE);
        let mut file = options.open(env::temp_dir()).unwrap();
        file.write_all(&[1; 10_000]).unwrap();
        file
    }

    #[test]
    fn the_kernel_syncs_files_in_the_background() {
        assert_eq!((size_of::<Request>(), size_of::<Completion>()), (64, 32));
        let queue = Queue::new().unwrap();
        for _ in 0..3 {
            queue.begin(&file()).unwrap();
            queue.finish(None).unwrap();
        }
        // An unfinished sync is not an error.
        queue.begin(&file()).unwrap();
    }

    #[test]
    fn each_file_has_its_own_result() {
        let (reader, _writer) = io::pipe().unwrap();
        // A pipe cannot be synced.
        let pipe = File::from(OwnedFd::from(reader));
        let file = file();
        let mut joint_sync = JointSync::default();
        let mut fails = |first, second| {
            let results = joint_sync.sync(first, second);
            results.map(|result| result.is_err())
        };
        assert_eq!(fails(&file, &file), [false, false]);
        assert_eq!(fails(&pipe, &file), [true, false]);
        assert_eq!(fails(&file, &pipe), [false, true]);
        assert_eq!(fails(&file, &file), [false, false]);

        let mut count = 0;
        let mut work = || count += 1;
        joint_sync.sync_during(&file, &mut work).unwrap();
        joint_sync.sync_during(&pipe, &mut work).unwrap_err();
        assert!(count >= 2, "{count}");
    }
}
