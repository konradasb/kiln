//! Messages with open files between a VM process and its helper.
//!
//! A message consists of the sizes of its two parts, its bytes, and its files. The files are
//! attached to additional bytes, because the kernel limits their number for each byte.
//!
//! The receiver requests each of these bytes with a byte in the other direction. The sender would
//! otherwise attach the files while the socket still contains previous bytes. macOS does not wait
//! until such a socket has space for the files, but fails with `EMSGSIZE`.

use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;

use kiln_unix_socket::{receive_with_files, send_with_files};

/// The number of files that are attached to one byte.
const FILES_PER_BYTE: usize = 64;

/// Sends a message.
///
/// # Errors
///
/// Fails if the peer has ended, or does not read the message before the timeout of the socket.
pub(super) fn send(mut stream: &UnixStream, bytes: &[u8], files: &[OwnedFd]) -> io::Result<()> {
    for size in [bytes.len(), files.len()] {
        let size = u64::try_from(size).map_err(io::Error::other)?;
        stream.write_all(&size.to_le_bytes())?;
    }
    stream.write_all(bytes)?;
    for files in files.chunks(FILES_PER_BYTE) {
        stream.read_exact(&mut [0])?;
        let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
        if repeat(|| send_with_files(stream, &[0], &files))? == 0 {
            return Err(ErrorKind::WriteZero.into());
        }
    }
    Ok(())
}

/// Receives a message, and returns its bytes and its files.
///
/// # Errors
///
/// Fails if the peer has ended, if it sends no complete message before the timeout of the socket,
/// or if this process cannot open as many files.
pub(super) fn receive(mut stream: &UnixStream) -> io::Result<(Vec<u8>, Vec<OwnedFd>)> {
    let mut sizes = [[0; 8]; 2];
    for size in &mut sizes {
        stream.read_exact(size)?;
    }
    let [byte_count, file_count] = sizes.map(u64::from_le_bytes);
    // The memory grows with the received bytes, whatever the peer has announced.
    let mut bytes = Vec::new();
    stream.take(byte_count).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).ok() != Some(byte_count) {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    let file_count = usize::try_from(file_count).map_err(io::Error::other)?;
    let mut files = Vec::new();
    while files.len() < file_count {
        stream.write_all(&[0])?;
        let previous = files.len();
        repeat(|| receive_with_files(stream, &mut [0], &mut files))?;
        if files.len() == previous {
            return Err(ErrorKind::UnexpectedEof.into());
        }
    }
    Ok((bytes, files))
}

/// Repeats an operation that a signal has interrupted.
fn repeat<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match operation() {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_message_arrives_with_all_of_its_files() {
        let (near, far) = UnixStream::pair().unwrap();
        // The bytes exceed the space of the socket, and the files that of one message.
        let bytes = vec![7; 1 << 20];
        let expected = bytes.clone();
        let sender = thread::spawn(move || {
            let (mut reader, writer) = io::pipe().unwrap();
            let files = (0..150).map(|_| writer.try_clone().unwrap().into());
            send(&near, &bytes, &files.collect::<Vec<_>>()).unwrap();
            send(&near, b"next", &[]).unwrap();
            drop((near, writer));
            let mut text = String::new();
            reader.read_to_string(&mut text).unwrap();
            text
        });
        let (received, files) = receive(&far).unwrap();
        assert!(received == expected);
        assert_eq!(files.len(), 150);
        for file in files {
            File::from(file).write_all(b"x").unwrap();
        }
        assert_eq!(receive(&far).unwrap().0, b"next");
        assert_eq!(sender.join().unwrap(), "x".repeat(150));
        assert_eq!(receive(&far).unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }

    /// The socket has space for the bytes, but not for the files.
    #[test]
    fn files_wait_for_a_slow_receiver() {
        let (near, far) = UnixStream::pair().unwrap();
        let sender = thread::spawn(move || {
            let files = [io::stdin().as_fd().try_clone_to_owned().unwrap()];
            send(&near, &[7; 8170], &files)
        });
        thread::sleep(Duration::from_millis(100));
        assert_eq!(receive(&far).unwrap().1.len(), 1);
        sender.join().unwrap().unwrap();
    }

    #[test]
    fn an_incomplete_message_is_an_error() {
        let (mut near, far) = UnixStream::pair().unwrap();
        near.write_all(&u64::MAX.to_le_bytes()).unwrap();
        near.write_all(&[0; 8]).unwrap();
        near.write_all(b"part").unwrap();
        drop(near);
        assert_eq!(receive(&far).unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }
}
