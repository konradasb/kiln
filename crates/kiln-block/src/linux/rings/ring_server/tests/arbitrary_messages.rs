//! A fork that sends arbitrary messages.

use proptest::prelude::*;
use proptest::sample::Index;

use super::*;

/// The limit of open files. Half of them are for connections and requests, and a quarter is for
/// connections.
const OPEN_FILES: usize = 100;

/// The token of a VM that follows the protocol. The fork cannot know it.
const SECRET: u64 = u64::MAX - 1;

/// The size in the request of this VM.
const SIZE: u16 = 77;

/// An action of the fork and its descendants. The fields of type `Index` choose a connection.
#[derive(Clone, Debug)]
enum Step {
    /// Connects a descendant.
    Connect(Index),
    /// Sends the start of a message with files.
    Send(Index, Vec<u8>, Vec<PassedFile>),
    /// Closes a connection.
    Close(Index),
    /// Calls `io_uring_setup` with this token.
    Call(u64),
}

/// A file in a message.
#[derive(Clone, Debug)]
enum PassedFile {
    /// `/dev/null`, which is always readable.
    Device,
    /// A directory with many names.
    Directory,
    /// A socket without a peer.
    Socket,
    /// The near end of a connection. The server then has both ends.
    Connection(Index),
}

/// Returns any token of the fork. There are few, so that calls find requests.
fn token() -> impl Strategy<Value = u64> {
    0..4_u64
}

/// Returns any message, which is often valid.
fn message() -> impl Strategy<Value = Vec<u8>> {
    let name = prop_oneof![
        "[a-z./]{0,8}".prop_map(String::into_bytes),
        prop::collection::vec(any::<u8>(), SocketName::SIZE),
    ];
    let name = name.prop_map(|name| {
        let mut bytes = [0; SocketName::SIZE];
        bytes[..name.len()].copy_from_slice(&name);
        SocketName::from_bytes(bytes)
    });
    prop_oneof![
        1 => Just(Message::Listener.to_bytes().to_vec()),
        2 => Just(Message::Connection.to_bytes().to_vec()),
        4 => (token(), any::<u16>())
            .prop_map(|(token, size)| Message::Ring { token, size }.to_bytes().to_vec()),
        1 => name.clone().prop_map(|name| Message::Socket(name).to_bytes().to_vec()),
        1 => name.prop_map(|name| Message::StreamSocket(name).to_bytes().to_vec()),
        1 => prop::collection::vec(any::<u8>(), 1..=MESSAGE_SIZE),
    ]
}

/// Returns any action.
fn step() -> impl Strategy<Value = Step> {
    let file = prop_oneof![
        Just(PassedFile::Device),
        Just(PassedFile::Directory),
        Just(PassedFile::Socket),
        any::<Index>().prop_map(PassedFile::Connection),
    ];
    let files = prop::collection::vec(file, 0..6);
    prop_oneof![
        2 => any::<Index>().prop_map(Step::Connect),
        6 => (any::<Index>(), message(), files)
            .prop_map(|(connection, message, files)| Step::Send(connection, message, files)),
        1 => any::<Index>().prop_map(Step::Close),
        1 => token().prop_map(Step::Call),
    ]
}

/// Opens a file for a message.
fn open_file(file: &PassedFile, connections: &[UnixStream]) -> OwnedFd {
    match file {
        PassedFile::Device => File::open("/dev/null").unwrap().into(),
        PassedFile::Directory => File::open("/").unwrap().into(),
        PassedFile::Socket => UnixStream::pair().unwrap().0.into(),
        PassedFile::Connection(index) => index.get(connections).try_clone().unwrap().into(),
    }
}

/// Performs an action of the fork with these connections. At least one connection always exists.
fn perform(server: &mut Server, connections: &mut Vec<UnixStream>, step: Step) {
    match step {
        Step::Connect(index) => {
            let (new, socket) = UnixStream::pair().unwrap();
            let message = Message::Connection.to_bytes();
            // The server has closed a connection after an invalid message.
            let _ = send_with_files(index.get(connections), &message, &[socket.as_fd()]);
            connections.push(new);
        }
        Step::Send(index, message, files) => {
            let files = files.iter().map(|file| open_file(file, connections));
            let files: Vec<_> = files.collect();
            let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
            let _ = send_with_files(index.get(connections), &message, &files);
        }
        Step::Close(index) if connections.len() > 1 => {
            connections.swap_remove(index.index(connections.len()));
        }
        Step::Close(_) => {}
        Step::Call(token) => {
            if let Some((request, branch)) = server.request_of(token).unwrap() {
                assert_eq!(request.token, token);
                // The request is not that of the first VM.
                assert!(branch.is_some());
            }
        }
    }
}

proptest! {
    /// The limits always apply, and the requests of other VMs remain.
    #[test]
    fn a_fork_with_arbitrary_messages_does_not_affect_others(
        steps in prop::collection::vec(step(), 0..60),
    ) {
        let (mut server, first) = server_with_limit(OPEN_FILES);
        let victim = connect(&first);
        let mut connections = vec![connect(&first)];
        request(&victim, SECRET, SIZE);
        receive_all(&mut server);
        for step in steps {
            perform(&mut server, &mut connections, step);
            receive_all(&mut server);
            prop_assert!(server.listener.is_none());
            prop_assert!(server.clients.len() <= OPEN_FILES / 4);
            let used: usize = server.clients.iter().map(|client| client.usage().files).sum();
            prop_assert!(used <= OPEN_FILES / 2);
        }
        let (kept, _) = server.request_of(SECRET).unwrap().unwrap();
        prop_assert_eq!(kept.size, SIZE);
        prop_assert!(is_served(&mut server, &first, 1));
    }
}
