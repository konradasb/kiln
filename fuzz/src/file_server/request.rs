//! Requests of a guest to the file server.

use arbitrary::{Arbitrary, Unstructured};
use rustix::process::{getegid, geteuid};

use super::{READ, RENAME, RENAME_WITH_FLAGS};

/// `FUSE_FALLOCATE`, which can exhaust the memory of the host.
const ALLOCATE: u32 = 43;

/// `FUSE_READDIR`.
const READ_DIRECTORY: u32 = 28;

/// `FUSE_READDIRPLUS`.
const READ_DIRECTORY_PLUS: u32 = 44;

/// The maximum allocation of a request, minus one.
const MAX_ALLOCATION: u64 = 0xf_ffff;

/// The number of node and handle numbers that requests use.
const NUMBER_COUNT: u8 = 8;

/// The maximum size of a reply: the largest content, and a page for the rest.
pub(super) const MAX_ROOM: u32 = (1 << 20) + 4096;

/// The names of files and extended attributes that requests use. Some of the files exist, and are
/// more frequent, because only they lead to further states.
const NAMES: [&[u8]; 16] = [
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
    b"file",
    b"file",
    b"file",
    b"file",
    b"tree",
    b"new",
];

/// The operations of most requests: those that the server supports, without the slow
/// synchronization of files.
const OPERATIONS: [u8; 29] = [
    1, 2, 3, 4, 5, 6, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 21, 22, 23, 24, 26, 27, 28, 29, 35,
    43, 44, 45,
];

/// The operations of half of the requests: `FUSE_LOOKUP`, `FUSE_OPEN`, `FUSE_READ` and
/// `FUSE_RENAME`. They read a file, or rename one that the server knows, only in the right order.
const SEQUENCES: [u8; 4] = [1, 14, 15, 12];

/// A request.
#[derive(Debug)]
pub(super) struct Request {
    /// The opcode: an index into the list of all operations, an index into the one of sequences
    /// from 64, or any opcode from 192.
    pub(super) operation: u8,
    /// The node number.
    pub(super) node: u8,
    /// The calling process in the guest.
    pub(super) caller: Caller,
    /// The arguments before the names.
    pub(super) arguments: Vec<Argument>,
    /// Whether the numbers of arguments and names differ from those of the operation.
    pub(super) has_any_form: bool,
    /// The names, as indices into the list.
    pub(super) names: [u8; 2],
    /// The remaining bytes.
    pub(super) rest: Option<Vec<u8>>,
    /// The size of the reply buffer, if it is not the maximum.
    pub(super) room: Option<u32>,
    /// Whether the server may attach the open file of the request to the reply.
    pub(super) wants_file: bool,
}

impl Arbitrary<'_> for Request {
    /// Creates mostly valid requests. Otherwise, sequences of them that succeed are rare.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        let (operation, node) = (input.arbitrary()?, input.int_in_range(0..=15)?);
        Ok(Self {
            operation,
            // Mostly the root of the shared directory, or the first file that the guest has looked
            // up.
            node: match node {
                0..NUMBER_COUNT => node,
                8..=11 => 1,
                _ => 2,
            },
            caller: input.arbitrary()?,
            arguments: input.arbitrary()?,
            has_any_form: input.ratio(1, 8)?,
            names: input.arbitrary()?,
            rest: rarely(input)?,
            room: rarely(input)?,
            wants_file: input.arbitrary()?,
        })
    }
}

/// Returns an arbitrary value in one of eight cases.
fn rarely<'input, T: Arbitrary<'input>>(
    input: &mut Unstructured<'input>,
) -> arbitrary::Result<Option<T>> {
    Ok(if input.ratio(1, 8)? {
        Some(input.arbitrary()?)
    } else {
        None
    })
}

impl Request {
    /// Returns the opcode.
    pub(super) fn operation(&self) -> u32 {
        match self.operation {
            192.. => u32::from(self.operation % 64),
            64.. => SEQUENCES[usize::from(self.operation) % SEQUENCES.len()].into(),
            index => OPERATIONS[usize::from(index) % OPERATIONS.len()].into(),
        }
    }

    /// Returns the number of the directory and the name of the file that the request refers to, if
    /// its operation has a name.
    pub(super) fn file(&self) -> (u8, &'static [u8]) {
        let name = NAMES[usize::from(self.names[0]) % NAMES.len()];
        (self.node % NUMBER_COUNT, name)
    }

    /// Returns the size of the reply buffer.
    pub(super) fn room(&self) -> u32 {
        self.room.map_or(MAX_ROOM, |room| room % (MAX_ROOM + 1))
    }

    /// Returns the bytes after the header.
    pub(super) fn body(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for argument in &self.arguments {
            argument.append_to(&mut body);
        }
        let mut name_count = self.names.len();
        if !self.has_any_form {
            let defaults = default_arguments(self.operation());
            if body.is_empty() {
                body.extend(defaults.iter().copied().flat_map(u64::to_ne_bytes));
            }
            body.resize(size_of_arguments(self.operation()), 0);
            name_count = name_count_of(self.operation());
        }
        for name in &self.names[..name_count] {
            body.extend(NAMES[usize::from(*name) % NAMES.len()]);
            body.push(0);
        }
        body.extend(self.rest.iter().flatten());
        body
    }
}

/// Returns the first arguments of a request without arguments in the input. Zeros would be invalid,
/// or have no effect.
fn default_arguments(operation: u32) -> &'static [u64] {
    match operation {
        // The shared directory itself as the new directory.
        RENAME | RENAME_WITH_FLAGS => &[1],
        // The first handle, the position and the size.
        READ | READ_DIRECTORY | READ_DIRECTORY_PLUS => &[0, 0, 64],
        _ => &[],
    }
}

/// Returns the size of the arguments of an operation, without names and content. Random arguments
/// rarely have the size of the longer ones.
fn size_of_arguments(operation: u32) -> usize {
    match operation {
        // `FUSE_SETATTR`.
        4 => 88,
        // `FUSE_FORGET`, `FUSE_MKDIR`, `FUSE_RENAME`, `FUSE_LINK`, `FUSE_OPEN`, `FUSE_SETXATTR`,
        // `FUSE_GETXATTR`, `FUSE_LISTXATTR` and `FUSE_OPENDIR`.
        2 | 9 | 12 | 13 | 14 | 21 | 22 | 23 | 27 => 8,
        // `FUSE_GETATTR`, `FUSE_MKNOD`, `FUSE_FSYNC`, `FUSE_FSYNCDIR`, `FUSE_CREATE` and
        // `FUSE_RENAME2`.
        3 | 8 | 20 | 30 | 35 | 45 => 16,
        // `FUSE_READ`, `FUSE_WRITE`, `FUSE_READDIR` and `FUSE_READDIRPLUS`.
        15 | 16 | 28 | 44 => 40,
        // `FUSE_RELEASE`, `FUSE_FLUSH`, `FUSE_RELEASEDIR` and `FUSE_LSEEK`.
        18 | 25 | 29 | 46 => 24,
        // `FUSE_INIT`.
        26 => 64,
        // `FUSE_FALLOCATE`.
        43 => 32,
        _ => 0,
    }
}

/// Returns the number of names in a request.
fn name_count_of(operation: u32) -> usize {
    match operation {
        // `FUSE_SYMLINK`, `FUSE_RENAME` and `FUSE_RENAME2`.
        6 | 12 | 45 => 2,
        // `FUSE_LOOKUP`, `FUSE_MKNOD`, `FUSE_MKDIR`, `FUSE_UNLINK`, `FUSE_RMDIR`, `FUSE_LINK`,
        // `FUSE_SETXATTR`, `FUSE_GETXATTR`, `FUSE_REMOVEXATTR` and `FUSE_CREATE`.
        1 | 8 | 9 | 10 | 11 | 13 | 21 | 22 | 24 | 35 => 1,
        _ => 0,
    }
}

/// The user and the group of a process in the guest.
#[derive(Clone, Copy, Debug)]
pub(super) enum Caller {
    /// Those of this process, which can assign new files only to itself unless it runs as root.
    Own,
    /// Root.
    Root,
    /// Any numbers.
    Any(u32, u32),
}

impl Arbitrary<'_> for Caller {
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=7)? {
            0..=4 => Self::Own,
            5 | 6 => Self::Root,
            _ => Self::Any(input.arbitrary()?, input.arbitrary()?),
        })
    }
}

impl Caller {
    /// Returns the numbers of the user and the group.
    fn numbers(self) -> [u32; 2] {
        match self {
            Self::Own => [geteuid().as_raw(), getegid().as_raw()],
            Self::Root => [0, 0],
            Self::Any(user, group) => [user, group],
        }
    }
}

/// An argument of a request.
#[derive(Clone, Copy, Debug)]
pub(super) enum Argument {
    /// A small 64-bit number, such as a node or a handle.
    Number(u8),
    /// An arbitrary 32-bit number.
    Word(u32),
    /// Flags or a mode with few bits set.
    Bit(u8),
}

impl Arbitrary<'_> for Argument {
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=2)? {
            0 => Self::Number(input.arbitrary()?),
            1 => Self::Word(input.arbitrary()?),
            _ => Self::Bit(input.arbitrary()?),
        })
    }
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

/// Returns a FUSE request.
pub(super) fn request_of(
    step_number: u64,
    operation: u32,
    node: u8,
    caller: Caller,
    body: &[u8],
) -> Vec<u8> {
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
    request.extend(caller.numbers().into_iter().flat_map(u32::to_ne_bytes));
    // The process and padding.
    request.extend([0; 8]);
    request.extend(body);
    request
}
