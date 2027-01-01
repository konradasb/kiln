//! The file server of a shared host directory, with arbitrary FUSE requests.
//!
//! The lab host contains files of its own. The server is therefore confined to a scratch directory,
//! as it is for a guest.

mod request;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;

use arbitrary::{Arbitrary, Unstructured};
use kiln_confinement::{Confinement, FileAccess, ThreadKind};
use kiln_file_server::{
    Access, Connection, ExtendedAttributes, FrameHeader, SavedFiles, serve_unconfined,
};
use kiln_test_files::TestDirectory;
use kiln_units::ByteSize;
use kiln_unix_socket::receive_with_files;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{OFlags, fcntl_getfl};
use rustix::io::Errno;

use crate::reached::reached;
use request::{Request, request_of};

/// The size of the largest file at the start, which exceeds the buffer of a socket.
const FILE_SIZE: u64 = 600 << 10;

/// The maximum size of the nodes in a state. The few files of a run take less.
const MAX_NODES_SIZE: ByteSize = ByteSize::from_mib(1);

/// `FUSE_LOOKUP`.
const LOOKUP: u32 = 1;

/// `FUSE_RENAME`.
const RENAME: u32 = 12;

/// `FUSE_RENAME2`.
const RENAME_WITH_FLAGS: u32 = 45;

/// `FUSE_READ`.
const READ: u32 = 15;

/// An action of the device.
#[derive(Debug)]
enum Step {
    /// Sends a request.
    Request(Request),
    /// Moves the nodes and handles of the guest to a new server.
    SaveAndRestore,
    /// Sends an arbitrary state to a new server.
    Restore(Vec<u8>),
}

impl Arbitrary<'_> for Step {
    /// Chooses an action with one byte. The derived implementation takes four, and libFuzzer then
    /// needs much longer for a sequence of useful requests.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=15)? {
            0..=13 => Self::Request(input.arbitrary()?),
            14 => Self::SaveAndRestore,
            _ => Self::Restore(input.arbitrary()?),
        })
    }
}

/// A server in a separate thread, which exits when the connection is closed.
struct Server(Connection);

impl Server {
    /// Starts a server for an open directory. An earlier guest can have removed the permission to
    /// open it again.
    fn start(root: &File, access: Access) -> Self {
        let (near, far) = UnixStream::pair().unwrap();
        let root = root.try_clone().unwrap();
        thread::spawn(move || {
            let confinement = Confinement::new(ThreadKind::FileServer).unwrap();
            let confinement = confinement.allow_files(FileAccess::ReadWrite, root.as_fd());
            confinement.unwrap().apply().unwrap();
            // The harness detects an early exit of the server.
            let _ = serve_unconfined(root.into(), access, ExtendedAttributes::Supported, &far);
        });
        Self(Connection::new(near).unwrap())
    }

    /// Sends a FUSE request, and checks the reply. Returns the reply and the attached files.
    fn request(&self, request: &[u8], room: u32, wants_file: bool) -> (Vec<u8>, Vec<OwnedFd>) {
        let size = u32::try_from(request.len()).unwrap();
        let mut socket = self.0.socket();
        let header = if wants_file {
            FrameHeader::request_with_file(size, room)
        } else {
            FrameHeader::request(size, room)
        };
        // The socket is empty, so it has room for a request of this size.
        let frame = [zerocopy::IntoBytes::as_bytes(&header), request].concat();
        assert_eq!(socket.write(&frame).unwrap(), frame.len());
        let mut header = [0; 8];
        let mut files = Vec::new();
        self.wait();
        let received = receive_with_files(socket, &mut header, &mut files).unwrap();
        assert_eq!(received, header.len());
        let [size, grant]: [u32; 2] = zerocopy::transmute!(header);
        assert_eq!(files.len(), usize::from(grant != 0));
        assert!(wants_file || files.is_empty());
        assert!(size <= room, "{size} bytes for {room}");
        let mut reply = vec![0; usize::try_from(size).unwrap()];
        self.receive(&mut reply);
        if let Some((header, _)) = reply.split_first_chunk::<16>() {
            assert_eq!(header[..4], size.to_ne_bytes());
            assert_eq!(
                header[8..],
                request[8..16],
                "the reply is for another request"
            );
        }
        (reply, files)
    }

    /// Waits until the socket has data, or the server has exited.
    fn wait(&self) {
        let socket = self.0.socket();
        while let Err(error) = poll(&mut [PollFd::new(socket, PollFlags::IN)], None) {
            // The timer signal of libFuzzer interrupts system calls.
            assert_eq!(error, Errno::INTR);
        }
    }

    /// Waits for this many bytes of a reply.
    fn receive(&self, mut bytes: &mut [u8]) {
        let mut socket = self.0.socket();
        while !bytes.is_empty() {
            match socket.read(bytes) {
                Ok(0) => unreachable!("the server has exited"),
                Ok(count) => bytes = &mut bytes[count..],
                Err(error) if error.kind() == ErrorKind::WouldBlock => self.wait(),
                Err(error) => unreachable!("{error}"),
            }
        }
    }
}

/// Checks that an attached file is a regular file in the shared directory, and that it is not
/// writable if the directory is read-only.
fn check_attached(file: OwnedFd, shared: &Path, access: Access) {
    let path = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
    assert!(path.starts_with(shared), "{}", path.display());
    let mode = fcntl_getfl(&file).unwrap() & OFlags::ACCMODE;
    assert!(access == Access::ReadWrite || mode == OFlags::RDONLY);
    assert!(File::from(file).metadata().unwrap().is_file());
}

/// Creates a shared directory, and a file next to it.
fn directory() -> TestDirectory {
    let directory = TestDirectory::new("fuzz");
    let shared = directory.join("shared");
    fs::create_dir_all(shared.join("tree")).unwrap();
    let mut file = File::create(shared.join("file")).unwrap();
    file.write_all(b"content").unwrap();
    file.set_len(FILE_SIZE).unwrap();
    fs::write(shared.join("tree/leaf"), "").unwrap();
    fs::write(directory.join("outside"), "outside").unwrap();
    symlink("../outside", shared.join("link")).unwrap();
    directory
}

/// Sends arbitrary requests of a guest, and replaces the server between some of them. Nothing
/// outside the shared directory changes.
pub fn file_server(data: &[u8]) {
    let mut input = Unstructured::new(data);
    let directory = directory();
    let shared = directory.join("shared");
    let access = match bool::arbitrary(&mut input) {
        Ok(true) => Access::ReadOnly,
        _ => Access::ReadWrite,
    };
    let initial = entries(&shared);
    let open_directory = File::open(&shared).unwrap();
    let mut server = Server::start(&open_directory, access);
    server.0.restore(None).unwrap();
    let mut known_files = BTreeSet::new();
    for number in 0.. {
        if input.is_empty() {
            break;
        }
        let Ok(step) = Step::arbitrary(&mut input) else {
            break;
        };
        match step {
            Step::Request(step) => {
                let (operation, room) = (step.operation(), step.room());
                let request = request_of(number, operation, step.node, step.caller, &step.body());
                let (reply, files) = server.request(&request, room, step.wants_file);
                count_success(operation, step.file(), &reply, &mut known_files);
                for file in files {
                    check_attached(file, &shared, access);
                }
            }
            Step::SaveAndRestore => {
                let state = server.0.save(MAX_NODES_SIZE).unwrap();
                server = Server::start(&open_directory, access);
                server.0.restore(Some(&state)).unwrap();
                assert_eq!(server.0.save(MAX_NODES_SIZE).unwrap(), state);
            }
            Step::Restore(state) => {
                if let Ok(state) = serde_json::from_slice::<SavedFiles>(&state) {
                    server = Server::start(&open_directory, access);
                    if server.0.restore(Some(&state)).is_err() {
                        break;
                    }
                }
            }
        }
    }
    let outside = fs::read_to_string(directory.join("outside")).unwrap();
    assert_eq!(outside, "outside");
    if access == Access::ReadOnly {
        let content = fs::read(shared.join("file")).unwrap();
        let (start, rest) = content.split_at(7);
        assert!(start == b"content" && rest.iter().all(|byte| *byte == 0));
        assert_eq!(entries(&shared), initial);
    }
}

/// Counts the successful requests that depend on earlier ones. `known_files` contains the files
/// that the guest has looked up, each with its directory and its name.
fn count_success(
    operation: u32,
    file: (u8, &'static [u8]),
    reply: &[u8],
    known_files: &mut BTreeSet<(u8, &'static [u8])>,
) {
    let Some((header, content)) = reply.split_first_chunk::<16>() else {
        return;
    };
    if header[4..8] != [0; 4] {
        return;
    }
    match operation {
        LOOKUP => drop(known_files.insert(file)),
        RENAME | RENAME_WITH_FLAGS if known_files.remove(&file) => reached("a renamed known file"),
        READ if !content.is_empty() => reached("content of an open file"),
        _ => {}
    }
}

/// Returns the paths and the attributes of a directory and of everything in it, except for the
/// times of accesses. Each change of an extended attribute also changes a time.
fn entries(path: &Path) -> Vec<(PathBuf, [i64; 9])> {
    let metadata = fs::symlink_metadata(path).unwrap();
    let attributes = [
        i64::try_from(metadata.ino()).unwrap(),
        metadata.mode().into(),
        metadata.uid().into(),
        metadata.gid().into(),
        i64::try_from(metadata.nlink()).unwrap(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    ];
    let mut all = vec![(path.to_owned(), attributes)];
    if metadata.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            all.extend(entries(&entry.unwrap().path()));
        }
    }
    all.sort_unstable();
    all
}

#[cfg(test)]
mod tests {
    use super::request::{Argument, Caller, MAX_ROOM};
    use super::*;

    /// The size of the header of a reply.
    const HEADER_SIZE: usize = 16;

    /// Returns the first number of a successful reply, such as that of a node or a handle.
    fn number(reply: &[u8]) -> u64 {
        assert_eq!(reply[4..8], [0; 4], "the request has failed");
        u64::from_ne_bytes(reply[HEADER_SIZE..HEADER_SIZE + 8].try_into().unwrap())
    }

    /// Detects a target whose requests all fail.
    #[test]
    fn a_process_of_the_guest_creates_a_directory_and_reads_a_large_file() {
        const MAKE_DIRECTORY: u32 = 9;
        const OPEN: u32 = 14;
        let directory = directory();
        let root = File::open(directory.join("shared")).unwrap();
        let server = Server::start(&root, Access::ReadWrite);
        server.0.restore(None).unwrap();
        let ask = |operation, node, body: &[u8]| {
            let request = request_of(1, operation, node, Caller::Own, body);
            server.request(&request, MAX_ROOM, false).0
        };
        ask(MAKE_DIRECTORY, 1, b"\xc0\x01\0\0\0\0\0\0new\0");
        assert!(directory.join("shared/new").is_dir());

        let node = number(&ask(LOOKUP, 1, b"file\0"));
        let handle = number(&ask(OPEN, u8::try_from(node).unwrap(), &[0; 8]));
        let body = [handle, 0, FILE_SIZE, 0, 0].map(u64::to_ne_bytes).concat();
        let reply = ask(READ, 1, &body);
        let (header, content) = reply.split_at(HEADER_SIZE);
        assert_eq!(header[4..8], [0; 4], "the read has failed");
        assert_eq!(content.len(), usize::try_from(FILE_SIZE).unwrap());
        assert!(content.starts_with(b"content\0"));

        let request = request_of(1, READ, 1, Caller::Own, &body);
        // The server does not attach the file to the reply of the first such request.
        server.request(&request, MAX_ROOM, true);
        let (_, mut files) = server.request(&request, MAX_ROOM, true);
        let shared = directory.join("shared");
        check_attached(files.pop().unwrap(), &shared, Access::ReadWrite);
    }

    /// Detects arguments of another size than the server requires.
    #[test]
    fn requests_with_few_arguments_are_valid() {
        const CHANGE_ATTRIBUTES: u8 = 4;
        const OPEN_DIRECTORY: u8 = 27;
        const READ_DIRECTORY: u8 = 28;
        let directory = directory();
        let root = File::open(directory.join("shared")).unwrap();
        let server = Server::start(&root, Access::ReadWrite);
        server.0.restore(None).unwrap();
        let ask = |operation, arguments| {
            let request = Request {
                // An opcode, and not an index.
                operation: 192 + operation,
                node: 1,
                caller: Caller::Own,
                arguments,
                has_any_form: false,
                names: [0; 2],
                rest: None,
                room: None,
                wants_file: false,
            };
            let request = request_of(1, request.operation(), 1, Caller::Own, &request.body());
            let reply = server.request(&request, 4096, false).0;
            assert_eq!(reply[4..8], [0; 4], "operation {operation} has failed");
            reply
        };
        ask(CHANGE_ATTRIBUTES, Vec::new());
        let handle = number(&ask(OPEN_DIRECTORY, Vec::new()));
        let arguments = [handle, 0, 4000].map(|number| Argument::Word(number.try_into().unwrap()));
        let zero = Argument::Word(0);
        let [handle, position, size] = arguments;
        let arguments = vec![handle, zero, position, zero, size];
        assert!(ask(READ_DIRECTORY, arguments).len() > HEADER_SIZE);
    }
}
