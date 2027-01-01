//! File descriptor passing over a connection (`SCM_RIGHTS`).
//!
//! The receiver can use a passed file with the access mode with which the sender has opened it. The
//! receiver needs no permission to open the file itself. A sandboxed VM can therefore receive
//! files.

use std::io::{self, ErrorKind, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::io::Errno;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, recvmsg, sendmsg,
};

use crate::system::{RECEIVE_FLAGS, SEND_FLAGS, close_on_exec};

/// The maximum number of files per message, which is the limit of Linux (`SCM_MAX_FD`). A fork with
/// many children passes several files for each child.
pub const MAX_PASSED_FILES: usize = 253;

/// The size of the ancillary data for the maximum number of files, and for one more: macOS accepts
/// that number, and would open the last file without reporting its descriptor.
const ROOM: usize = rustix::cmsg_space!(ScmRights(MAX_PASSED_FILES + 1));

/// Sends the start of `bytes`, and attaches `files` to the first byte. Returns the number of bytes
/// sent. If it is not zero, all files were sent too.
///
/// # Errors
///
/// Fails like a write to the connection, or if there are more than [`MAX_PASSED_FILES`].
pub fn send_with_files(
    stream: impl AsFd,
    bytes: &[u8],
    files: &[BorrowedFd<'_>],
) -> io::Result<usize> {
    let mut room = [MaybeUninit::uninit(); ROOM];
    let mut messages = SendAncillaryBuffer::new(&mut room);
    // The explicit check is necessary, because there is space for one more file.
    let has_room = files.len() <= MAX_PASSED_FILES
        && (files.is_empty() || messages.push(SendAncillaryMessage::ScmRights(files)));
    if !has_room {
        return Err(ErrorKind::InvalidInput.into());
    }
    let bytes = [IoSlice::new(bytes)];
    Ok(sendmsg(stream, &bytes, &mut messages, SEND_FLAGS)?)
}

/// Reads into `bytes`, and appends the attached files to `files`. Returns the number of bytes read,
/// which is zero at the end of the connection.
///
/// # Errors
///
/// Fails if the read fails, if a message has more files than [`MAX_PASSED_FILES`] or than this
/// process can open, or if a packet is longer than `bytes`. The received files are then closed. In
/// the last three cases, the kind of the error is [`ErrorKind::InvalidData`], and the bytes are
/// lost.
pub fn receive_with_files(
    stream: impl AsFd,
    bytes: &mut [u8],
    files: &mut Vec<OwnedFd>,
) -> io::Result<usize> {
    receive_all_files(stream, bytes, files, RecvFlags::empty())
}

/// Like [`receive_with_files`], but never waits, also on a blocking socket. The other program can
/// share the open socket, so it could make the socket blocking, or receive a message itself after
/// this process has noticed it.
///
/// # Errors
///
/// Fails like [`receive_with_files`], or with [`ErrorKind::WouldBlock`] if there is no message.
/// After [`ErrorKind::InvalidData`], `files` contains the files that were received nevertheless.
pub fn receive_with_files_now(
    stream: impl AsFd,
    bytes: &mut [u8],
    files: &mut Vec<OwnedFd>,
) -> io::Result<usize> {
    receive_all_files(stream, bytes, files, RecvFlags::DONTWAIT)
}

/// Reads into `bytes` with these additional flags, and appends the attached files to `files`. After
/// [`ErrorKind::InvalidData`], these are the files that this process has received nevertheless.
fn receive_all_files(
    stream: impl AsFd,
    bytes: &mut [u8],
    files: &mut Vec<OwnedFd>,
    flags: RecvFlags,
) -> io::Result<usize> {
    let (size, passed, flags) = receive(stream, bytes, flags)?;
    let count = passed.len();
    files.extend(passed);
    if flags.contains(ReturnFlags::CTRUNC) || count > MAX_PASSED_FILES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "the message contains more files than this process can receive",
        ));
    }
    if flags.contains(ReturnFlags::TRUNC) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "the packet exceeds the maximum size",
        ));
    }
    Ok(size)
}

/// Reads from a stream like [`receive_with_files`], but succeeds without some of the attached files
/// if this process has reached its limit of open files.
///
/// # Errors
///
/// Fails if the read fails.
pub fn receive_with_available_files(
    stream: impl AsFd,
    bytes: &mut [u8],
    files: &mut Vec<OwnedFd>,
) -> io::Result<usize> {
    let (size, passed, _) = receive(stream, bytes, RecvFlags::empty())?;
    files.extend(passed);
    Ok(size)
}

/// Reads into `bytes` with these additional flags. Returns the number of bytes read, the attached
/// files and the flags of the message.
fn receive(
    stream: impl AsFd,
    bytes: &mut [u8],
    flags: RecvFlags,
) -> io::Result<(usize, Vec<OwnedFd>, ReturnFlags)> {
    let mut room = [MaybeUninit::uninit(); ROOM];
    let mut messages = RecvAncillaryBuffer::new(&mut room);
    let mut bytes = [IoSliceMut::new(bytes)];
    let mut receive = || recvmsg(&stream, &mut bytes, &mut messages, RECEIVE_FLAGS | flags);
    let received = match receive() {
        // At the limit of open files, macOS has removed the files from the message, but not the
        // bytes. The error depends on the number of files. Linux returns the bytes at once.
        Err(Errno::MFILE | Errno::MSGSIZE) => {
            let mut received = receive()?;
            received.flags |= ReturnFlags::CTRUNC;
            received
        }
        result => result?,
    };
    let passed = messages.drain().filter_map(|message| match message {
        RecvAncillaryMessage::ScmRights(files) => Some(files),
        _ => None,
    });
    let passed: Vec<_> = passed.flatten().collect();
    close_on_exec(&passed)?;
    Ok((received.bytes, passed, received.flags))
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Seek, Write, pipe};
    use std::os::unix::net::{UnixDatagram, UnixStream};

    use super::*;

    #[test]
    fn a_file_comes_with_its_bytes() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        let (mut reader, mut writer) = pipe().unwrap();
        assert_eq!(send_with_files(&sender, b"one", &[]).unwrap(), 3);
        let files = [writer.as_fd(), reader.as_fd()];
        assert_eq!(send_with_files(&sender, b"two", &files).unwrap(), 3);

        let mut bytes = [0; 16];
        let mut files = Vec::new();
        let mut count = 0;
        while count < 6 {
            let room = &mut bytes[count..];
            count += receive_with_files(&receiver, room, &mut files).unwrap();
        }
        assert_eq!(&bytes[..6], b"onetwo");
        assert_eq!(files.len(), 2);
        let mut passed = File::from(files.swap_remove(0));
        assert!(passed.stream_position().is_err(), "it is a pipe");
        passed.write_all(b"hello").unwrap();
        writer.write_all(b"!").unwrap();
        drop((passed, writer));
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello!");

        drop(sender);
        assert_eq!(
            receive_with_files(&receiver, &mut bytes, &mut files).unwrap(),
            0
        );
    }

    #[test]
    fn a_packet_that_is_too_long_is_an_error() {
        let (sender, receiver) = UnixDatagram::pair().unwrap();
        sender.send(b"12345").unwrap();
        sender.send(b"1234").unwrap();
        let mut bytes = [0; 4];
        let mut receive = || receive_with_files(&receiver, &mut bytes, &mut Vec::new());
        assert_eq!(receive().unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(receive().unwrap(), 4);
    }

    #[test]
    fn a_missing_message_is_not_awaited() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        let mut bytes = [0; 4];
        let mut receive = || receive_with_files_now(&receiver, &mut bytes, &mut Vec::new());
        assert_eq!(receive().unwrap_err().kind(), ErrorKind::WouldBlock);
        assert_eq!(send_with_files(&sender, b"one", &[]).unwrap(), 3);
        assert_eq!(receive().unwrap(), 3);
        drop(sender);
        assert_eq!(receive().unwrap(), 0);
    }

    #[test]
    fn too_many_files_are_an_error() {
        let (sender, _receiver) = UnixStream::pair().unwrap();
        let files = [sender.as_fd(); MAX_PASSED_FILES + 1];
        let error = send_with_files(&sender, b"x", &files).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }

    /// macOS accepts one file more than Linux, and opens the files that do not fit into the
    /// ancillary data too.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn all_files_of_a_message_with_too_many_are_closed() {
        const COUNT: usize = MAX_PASSED_FILES + 1;
        let (sender, receiver) = UnixStream::pair().unwrap();
        let (mut reader, writer) = pipe().unwrap();
        let files = [writer.as_fd(); COUNT];
        let mut room = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(COUNT))];
        let mut messages = SendAncillaryBuffer::new(&mut room);
        assert!(messages.push(SendAncillaryMessage::ScmRights(&files)));
        sendmsg(&sender, &[IoSlice::new(b"x")], &mut messages, SEND_FLAGS).unwrap();
        let error = receive_with_files(&receiver, &mut [0], &mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        // The pipe ends only once all of its writers are closed.
        drop(writer);
        rustix::io::ioctl_fionbio(&reader, true).unwrap();
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    }
}
