//! The file server of a shared host directory, with arbitrary FUSE requests.
//!
//! The lab host contains files of its own. The server is therefore confined to a scratch directory,
//! as it is for a guest.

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

/// `FUSE_FALLOCATE`, which can exhaust the memory of the host.
const ALLOCATE: u32 = 43;

/// The maximum allocation of a request, minus one.
const MAX_ALLOCATION: u64 = 0xf_ffff;

/// The number of node and handle numbers that requests use.
const NUMBER_COUNT: u8 = 8;

/// The maximum size of the nodes in a state. The few files of a run take less.
const MAX_NODES_SIZE: ByteSize = ByteSize::from_mib(1);

/// The names of files and extended attributes that requests use. Some of the files exist.
const NAMES: [&[u8]; 10] = [
    b"file",
    b"new",
    b"tree",
    b"link",
    b"a",
    b"..",
    b"tree/leaf",
    b"",
    b"user.a",
    b"security.a",
];

/// An action of the device.
#[derive(Arbitrary, Debug)]
enum Step {
    /// Sends a request.
    Request {
        /// The opcode.
        operation: u8,
        /// The node number.
        node: u8,
        /// The arguments before the names.
        arguments: Vec<Argument>,
        /// The names, as indices into the list.
        names: [Option<u8>; 2],
        /// The remaining bytes.
        rest: Vec<u8>,
        /// The size of the reply buffer.
        room: u16,
        /// Whether the server may attach the open file of the request to the reply.
        wants_file: bool,
    },
    /// Moves the nodes and handles of the guest to a new server.
    SaveAndRestore,
    /// Sends an arbitrary state to a new server.
    Restore(Vec<u8>),
}

/// An argument of a request.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Argument {
    /// A small 64-bit number, such as a node or a handle.
    Number(u8),
    /// An arbitrary 32-bit number.
    Word(u32),
    /// Flags or a mode with few bits set.
    Bit(u8),
}

impl Argument {
    /// Appends the argument to a request.
    fn append_to(self, request: &mut Vec<u8>) {
        match self {
            Self::Number(number) => {
                request.extend(u64::from(number % NUMBER_COUNT).to_ne_bytes());
            }
            Self::Word(word) => request.extend(word.to_ne_bytes()),
            Self::Bit(bit) => request.extend((1_u32 << (bit % 32)).to_ne_bytes()),
        }
    }
}

/// A server in a separate thread, which exits when the connection is closed.
struct Server(Connection);

impl Server {
    /// Starts a server for a directory.
    fn start(directory: &TestDirectory, access: Access) -> Self {
        let (near, far) = UnixStream::pair().unwrap();
        let root = File::open(directory.join("shared")).unwrap();
        thread::spawn(move || {
            let confinement = Confinement::new(ThreadKind::FileServer).unwrap();
            let confinement = confinement.allow_files(FileAccess::ReadWrite, root.as_fd());
            confinement.unwrap().apply().unwrap();
            // The harness detects an early exit of the server.
            let _ = serve_unconfined(root.into(), access, ExtendedAttributes::Supported, &far);
        });
        Self(Connection::new(near).unwrap())
    }

    /// Sends a FUSE request, and checks the reply. Returns the attached files.
    fn request(&self, request: &[u8], room: u32, wants_file: bool) -> Vec<OwnedFd> {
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
        files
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

/// Returns a FUSE request.
fn request_of(step_number: u64, operation: u32, node: u8, body: &[u8]) -> Vec<u8> {
    let mut body = body.to_vec();
    if operation == ALLOCATE
        && let Some(length) = body.get_mut(16..24)
    {
        let allocated = u64::from_ne_bytes((&*length).try_into().unwrap());
        length.copy_from_slice(&(allocated & MAX_ALLOCATION).to_ne_bytes());
    }
    let mut request = Vec::new();
    request.extend(u32::try_from(40 + body.len()).unwrap().to_ne_bytes());
    request.extend(operation.to_ne_bytes());
    request.extend(step_number.to_ne_bytes());
    request.extend(u64::from(node % NUMBER_COUNT).to_ne_bytes());
    // The user, the group, the process and padding.
    request.extend([0; 16]);
    request.extend(body);
    request
}

/// Sends arbitrary requests of a guest, and replaces the server between some of them. Nothing
/// outside the shared directory changes.
pub fn file_server(data: &[u8]) {
    let mut input = Unstructured::new(data);
    let directory = TestDirectory::new("fuzz");
    let shared = directory.join("shared");
    fs::create_dir_all(shared.join("tree")).unwrap();
    fs::write(shared.join("file"), "content").unwrap();
    fs::write(shared.join("tree/leaf"), "").unwrap();
    fs::write(directory.join("outside"), "outside").unwrap();
    symlink("../outside", shared.join("link")).unwrap();
    let access = match bool::arbitrary(&mut input) {
        Ok(true) => Access::ReadOnly,
        _ => Access::ReadWrite,
    };
    let initial = entries(&shared);
    let mut server = Server::start(&directory, access);
    server.0.restore(None).unwrap();
    for number in 0.. {
        if input.is_empty() {
            break;
        }
        let Ok(step) = Step::arbitrary(&mut input) else {
            break;
        };
        match step {
            Step::Request {
                operation,
                node,
                arguments,
                names,
                rest,
                room,
                wants_file,
            } => {
                let mut body = Vec::new();
                for argument in arguments {
                    argument.append_to(&mut body);
                }
                for name in names.into_iter().flatten() {
                    body.extend(NAMES[usize::from(name) % NAMES.len()]);
                    body.push(0);
                }
                body.extend(rest);
                let operation = u32::from(operation % 64);
                let request = request_of(number, operation, node, &body);
                for file in server.request(&request, room.into(), wants_file) {
                    check_attached(file, &shared, access);
                }
            }
            Step::SaveAndRestore => {
                let state = server.0.save(MAX_NODES_SIZE).unwrap();
                server = Server::start(&directory, access);
                server.0.restore(Some(&state)).unwrap();
                assert_eq!(server.0.save(MAX_NODES_SIZE).unwrap(), state);
            }
            Step::Restore(state) => {
                if let Ok(state) = serde_json::from_slice::<SavedFiles>(&state) {
                    server = Server::start(&directory, access);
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
        assert_eq!(fs::read_to_string(shared.join("file")).unwrap(), "content");
        assert_eq!(entries(&shared), initial);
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
