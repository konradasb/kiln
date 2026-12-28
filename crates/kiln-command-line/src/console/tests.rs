//! Tests with a socket in place of a VM.

use std::os::fd::OwnedFd;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[cfg(target_os = "linux")]
use nix::sys::pthread::{pthread_kill, pthread_self};
#[cfg(target_os = "linux")]
use nix::sys::signal::Signal;

use super::*;

/// The maximum time to wait for the end of a session.
const DEADLINE: Duration = Duration::from_secs(60);

/// A terminal that accepts no output until the test ends.
struct BlockedTerminal {
    /// Reports the first write.
    is_blocked: Sender<()>,
    /// Is closed at the end of the test.
    end: Receiver<()>,
}

impl Write for BlockedTerminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = self.is_blocked.send(());
        let _ = self.end.recv();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A terminal whose output a test can read.
#[derive(Clone, Default)]
struct Screen(Arc<Mutex<Vec<u8>>>);

impl Write for Screen {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Returns a session, the other end of its input and the other end of its console.
fn session() -> (Session, UnixStream, UnixStream) {
    let (stream, guest) = UnixStream::pair().unwrap();
    let (source, keys) = UnixStream::pair().unwrap();
    let input = ConsoleInput {
        console: stream.try_clone().unwrap(),
        source: Some(File::from(OwnedFd::from(source))),
        end_key: Some(terminal::END_KEY),
        waiting: Vec::new(),
    };
    stream.set_nonblocking(true).unwrap();
    (Session { stream, input }, keys, guest)
}

/// Runs a session, and returns the channel for its end.
fn run(session: Session, output: impl Write + Send + 'static) -> Receiver<End> {
    let (ended, end) = channel();
    // The mask of blocked signals applies only to this thread and those of the session.
    thread::spawn(move || {
        let signals = EndSignals::block().unwrap();
        ended.send(session.run(signals, output).unwrap()).unwrap();
    });
    end
}

#[test]
fn the_end_key_detaches_from_a_blocked_terminal() {
    let (session, mut keys, mut guest) = session();
    let (is_blocked, blocked) = channel();
    let (_test, end) = channel();
    let ended = run(session, BlockedTerminal { is_blocked, end });
    guest.write_all(b"output").unwrap();
    blocked.recv_timeout(DEADLINE).unwrap();
    keys.write_all(b"text").unwrap();
    let mut received = [0; 4];
    guest.read_exact(&mut received).unwrap();
    assert_eq!(&received, b"text");
    keys.write_all(&[terminal::END_KEY]).unwrap();
    assert_eq!(ended.recv_timeout(DEADLINE), Ok(End::User));
}

/// The key also works if the guest reads no input.
#[test]
fn the_end_key_detaches_from_a_guest_that_accepts_no_input() {
    let (session, mut keys, guest) = session();
    // Fill the buffer of the socket.
    while (&session.stream).write(&[b'x'; 1 << 10]).is_ok() {}
    let ended = run(session, Screen::default());
    keys.write_all(b"text").unwrap();
    keys.write_all(&[terminal::END_KEY]).unwrap();
    assert_eq!(ended.recv_timeout(DEADLINE), Ok(End::User));
    drop(guest);
}

#[test]
#[cfg(target_os = "linux")]
fn a_signal_is_the_end_of_the_user() {
    let end = thread::spawn(|| {
        let signals = EndSignals::block().unwrap();
        pthread_kill(pthread_self(), Signal::SIGTERM).unwrap();
        wait_for_signal(&signals).unwrap()
    });
    assert_eq!(end.join().unwrap(), End::User);
}

#[test]
fn the_remaining_output_of_a_stopped_vm_is_printed() {
    let (mut session, _keys, mut guest) = session();
    // The VM no longer accepts this input.
    session.input.waiting = b"input".to_vec();
    guest.set_nonblocking(true).unwrap();
    let mut expected = Vec::new();
    // On Linux, the output takes several reads.
    while expected.len() < 3 * READ_SIZE
        && let Ok(count) = guest.write(&[b'y'; 1 << 10])
    {
        expected.resize(expected.len() + count, b'y');
    }
    drop(guest);
    let screen = Screen::default();
    let ended = run(session, screen.clone());
    assert_eq!(ended.recv_timeout(DEADLINE), Ok(End::Guest));
    assert!(*screen.0.lock().unwrap() == expected);
}
