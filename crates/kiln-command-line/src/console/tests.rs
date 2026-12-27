//! Tests with a socket in place of a VM.

use std::io;
use std::os::fd::OwnedFd;
use std::thread;

#[cfg(target_os = "linux")]
use nix::sys::pthread::{pthread_kill, pthread_self};
#[cfg(target_os = "linux")]
use nix::sys::signal::Signal;

use super::*;

/// The output of the guest between two prints. It fits into the buffer of a socket.
const CHUNK: [u8; 1 << 10] = [b'y'; 1 << 10];

/// The number of prints after which the guest stops.
const LAST_PRINT: usize = 1000;

/// A terminal that is slower than the guest: new output has always arrived after each print.
struct SlowTerminal<F> {
    /// The guest, until it stops.
    guest: Option<UnixStream>,
    /// The number of prints.
    prints: usize,
    /// The action of the user during the second print.
    act: F,
}

impl<F: FnMut()> Write for SlowTerminal<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.prints += 1;
        if self.prints == 2 {
            (self.act)();
        }
        if self.prints == LAST_PRINT {
            self.guest = None;
        }
        if let Some(guest) = &mut self.guest {
            guest.write_all(&CHUNK)?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Returns a session and the other end of its console.
fn session(input: Option<UnixStream>) -> (Session, UnixStream) {
    let (stream, guest) = UnixStream::pair().unwrap();
    stream.set_nonblocking(true).unwrap();
    let session = Session {
        stream,
        input: input.map(|input| File::from(OwnedFd::from(input))),
        end_key: Some(terminal::END_KEY),
        waiting: Vec::new(),
    };
    (session, guest)
}

/// Runs a session with a guest that always has more output. Returns the side that ended the
/// session, and the number of prints before.
fn run_with_busy_guest(input: Option<UnixStream>, act: impl FnMut() + Send) -> (End, usize) {
    // The mask of blocked signals applies only to this thread.
    thread::scope(|scope| {
        let run = scope.spawn(|| {
            let signals = EndSignals::block().unwrap();
            let (session, mut guest) = session(input);
            guest.write_all(&CHUNK).unwrap();
            let mut terminal = SlowTerminal {
                guest: Some(guest),
                prints: 0,
                act,
            };
            let end = session.run(&signals, &mut terminal).unwrap();
            (end, terminal.prints)
        });
        run.join().unwrap()
    })
}

#[test]
fn the_end_key_detaches_during_continuous_output() {
    let (input, mut keys) = UnixStream::pair().unwrap();
    let press = || keys.write_all(&[terminal::END_KEY]).unwrap();
    assert_eq!(run_with_busy_guest(Some(input), press), (End::User, 2));
}

#[test]
#[cfg(target_os = "linux")]
fn a_signal_ends_the_session_during_continuous_output() {
    // The session runs in the thread that prints.
    let terminate = || pthread_kill(pthread_self(), Signal::SIGTERM).unwrap();
    assert_eq!(run_with_busy_guest(None, terminate), (End::User, 2));
}

#[test]
fn the_remaining_output_of_a_stopped_vm_is_printed() {
    let (mut session, mut guest) = session(None);
    // The VM no longer accepts this input.
    session.waiting = b"input".to_vec();
    guest.set_nonblocking(true).unwrap();
    let mut expected = Vec::new();
    // On Linux, the output takes several reads.
    while expected.len() < 3 * READ_SIZE
        && let Ok(count) = guest.write(&CHUNK)
    {
        expected.extend_from_slice(&CHUNK[..count]);
    }
    drop(guest);
    let printed = thread::spawn(move || {
        let mut printed = Vec::new();
        let end = session.run(&EndSignals::block().unwrap(), &mut printed);
        assert_eq!(end.unwrap(), End::Guest);
        printed
    });
    assert!(printed.join().unwrap() == expected);
}
