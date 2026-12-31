//! The warnings of the VMs in the output of the tests, which explain rare failures.

use std::sync::LazyLock;
use std::thread;
use std::time::Instant;

use log::{LevelFilter, Log, Metadata, Record};

/// The time of the first use, from which all times count.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Writes each message directly to standard error.
///
/// The confined threads of a VM log too, and the kernel kills the process at any other system call,
/// such as `getpid`.
///
/// The output that the test harness captures has a lock. A process that was forked while another
/// thread held the lock could never log.
struct WarningOutput;

impl Log for WarningOutput {
    fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &Record<'_>) {
        let thread = thread::current();
        let line = format!(
            "{:9.3} s, {}: {}: {}\n",
            START.elapsed().as_secs_f64(),
            thread.name().unwrap_or("unnamed"),
            record.level(),
            record.args()
        );
        let _ = rustix::io::write(rustix::stdio::stderr(), line.as_bytes());
    }

    fn flush(&self) {}
}

/// Shows the warnings and errors of all VMs in this process from now on.
pub(crate) fn show_warnings() {
    LazyLock::force(&START);
    // Another test may have done this already.
    if log::set_logger(&WarningOutput).is_ok() {
        log::set_max_level(LevelFilter::Warn);
    }
}
