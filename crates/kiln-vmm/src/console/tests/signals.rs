//! Tests of system calls that a signal interrupts.

use libc::{SIGUSR1, c_int, c_void, siginfo_t};
use vmm_sys_util::signal::{Killable, register_signal_handler};

use super::*;

/// A signal handler without effect.
extern "C" fn ignore(_signal: c_int, _info: *mut siginfo_t, _context: *mut c_void) {}

/// Executes the function in a thread that receives signals continuously.
fn run_with_signals<T: Send + 'static>(function: impl FnOnce() -> T + Send + 'static) -> T {
    register_signal_handler(SIGUSR1, ignore).unwrap();
    let running = thread::spawn(function);
    while !running.is_finished() {
        running.kill(SIGUSR1).unwrap();
    }
    running.join().unwrap()
}

#[test]
fn a_signal_does_not_end_the_input() {
    let (reader, _writer) = pipe().unwrap();
    let input = InputFile::AlwaysReady(OwnedFd::from(reader).into());
    run_with_signals(move || {
        let end = Instant::now() + Duration::from_millis(200);
        while Instant::now() < end {
            assert_eq!(input.read().unwrap(), None);
        }
    });
}

#[test]
fn a_signal_does_not_end_the_last_output() {
    const SIZE: usize = 4 << 20;
    let (mut far, near) = UnixStream::pair().unwrap();
    near.set_nonblocking(true).unwrap();
    let reading = thread::spawn(move || {
        // The socket is full in the meantime.
        thread::sleep(Duration::from_millis(100));
        let mut received = Vec::new();
        far.read_to_end(&mut received).unwrap();
        received.len()
    });
    run_with_signals(move || {
        let mut output = pending_output::PendingOutput::after(vec![b'a'; SIZE]);
        output.finish(&near, Instant::now() + DEADLINE);
    });
    assert_eq!(reading.join().unwrap(), SIZE);
}
