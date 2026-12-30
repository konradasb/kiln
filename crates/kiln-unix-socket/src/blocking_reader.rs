//! Blocking reads that reliably notice the end of a connection.

use std::io::{self, Read};
use std::os::unix::net::UnixStream;

use crate::system;

/// Reads from a Unix socket in blocking mode until the end of the connection.
///
/// On macOS, a `read` that begins while either program shuts down the socket can miss the
/// shutdown. It then blocks until the other program closes the socket, and ignores the timeout of
/// the socket. `poll` does not have this error, so the reader waits for each read with `poll`. On
/// Linux, the reader only reads.
///
/// Only one thread may read from the socket at a time.
#[derive(Clone, Copy, Debug)]
pub struct BlockingReader<'socket>(pub &'socket UnixStream);

impl Read for BlockingReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Self(mut socket) = *self;
        system::wait_for_data(socket)?;
        socket.read(buffer)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Write};
    use std::net::Shutdown;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;
    use std::time::Duration;
    use std::{hint, thread};

    use super::*;

    #[test]
    fn no_shutdown_is_missed() {
        const ROUNDS: usize = 20_000;

        let (sender, results) = channel();
        // A missed shutdown blocks this thread forever, so the test does not wait for it.
        thread::spawn(move || {
            for round in 0..ROUNDS {
                let (local, remote) = UnixStream::pair().unwrap();
                let is_reading = AtomicBool::new(false);
                let size = thread::scope(|scope| {
                    let reader = scope.spawn(|| {
                        is_reading.store(true, Ordering::Relaxed);
                        BlockingReader(&local).read(&mut [0; 8]).unwrap()
                    });
                    while !is_reading.load(Ordering::Relaxed) {
                        hint::spin_loop();
                    }
                    // The error depends on the exact time of the shutdown.
                    (0..round % 500).for_each(|_| hint::spin_loop());
                    let side = if round % 2 == 0 { &local } else { &remote };
                    side.shutdown(Shutdown::Both).unwrap();
                    reader.join().unwrap()
                });
                sender.send(size).unwrap();
            }
        });
        for _ in 0..ROUNDS {
            assert_eq!(results.recv_timeout(Duration::from_secs(10)), Ok(0));
        }
    }

    #[test]
    fn the_timeout_of_the_socket_applies() {
        let (local, remote) = UnixStream::pair().unwrap();
        local
            .set_read_timeout(Some(Duration::from_millis(1)))
            .unwrap();
        let error = BlockingReader(&local).read(&mut [0; 8]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        (&remote).write_all(b"data").unwrap();
        assert_eq!(BlockingReader(&local).read(&mut [0; 8]).unwrap(), 4);
    }
}
