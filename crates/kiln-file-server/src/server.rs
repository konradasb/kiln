//! The server: a loop that handles the requests of a guest in order.
//!
//! All state belongs to one thread. The server therefore needs no locks, and its state is
//! consistent at a fork. The guest can have many requests in flight, but a slow one delays those
//! behind it.

mod arguments;
mod attribute_names;
mod attributes;
mod content;
mod directories;
mod entries;
mod extended_attributes;
mod handles;
mod names;
mod nodes;
mod reply;

use std::collections::BTreeSet;
use std::io::{self, ErrorKind, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::rc::Rc;

use kiln_unix_socket::send_with_files;
use rustix::fs::{AtFlags, RenameFlags};
use rustix::io::Errno;

use crate::frame::FrameKind;
use crate::frame_reader::FrameReader;
use crate::fuse::{self, Operation, RequestHeader, capabilities};
use crate::open_file::{FileGrant, FileUse};
use crate::saved::SavedFiles;
use crate::system::{FileReference, Listings, rename_flags_from_guest};
use crate::vm_socket::VmSocket;
use crate::{Access, ExtendedAttributes, ServerForks};
use arguments::Arguments;
use directories::Detail;
use handles::Handles;
use nodes::Nodes;
use reply::{Reply, frame_for_vmm};

/// The maximum number of background requests that the guest has in flight.
const MAX_BACKGROUND: u16 = 128;

/// The page size of the guest.
const PAGE_SIZE: u32 = 4096;

/// The privileges of a server process.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Privileges {
    /// The maximum number of files to which the server keeps a reference.
    pub(crate) max_descriptors: usize,
    /// The maximum number of files that the guest has open.
    pub(crate) max_open_files: usize,
    /// Whether the server can assign new files to the user who creates them in the guest.
    pub(crate) can_change_owners: bool,
    /// Whether the server forks itself on request.
    pub(crate) forks: ServerForks,
}

/// The privileges of a server in tests. It keeps few descriptors, so that it often reopens files.
const TEST_PRIVILEGES: Privileges = Privileges {
    max_descriptors: 4,
    max_open_files: usize::MAX,
    can_change_owners: true,
    forks: ServerForks::Refused,
};

/// Serves a directory in the calling thread without confinement, until the other end of the socket
/// is closed. This function is for tests. Use
/// [`Connection::start_server`](crate::Connection::start_server) for guests.
///
/// # Errors
///
/// Fails if the other end violates the protocol, or the socket fails.
pub fn serve_unconfined(
    directory: OwnedFd,
    access: Access,
    extended_attributes: ExtendedAttributes,
    socket: &UnixStream,
) -> io::Result<()> {
    Server::new(directory, access, extended_attributes, TEST_PRIVILEGES).serve(
        socket,
        None,
        |_, _, _| Err(io::ErrorKind::Unsupported.into()),
    )
}

/// A server of a shared directory for one guest.
#[derive(Debug)]
pub(crate) struct Server {
    /// The access of the guest.
    access: Access,
    /// Whether the guest can use extended attributes.
    extended_attributes: ExtendedAttributes,
    /// Whether new files can belong to the user who creates them in the guest.
    can_change_owners: bool,
    /// The files and directories that the guest has looked up.
    nodes: Nodes,
    /// The open files of the guest.
    handles: Handles,
    /// The positions of the guest in open directories.
    listings: Listings,
    /// The reply to the current request.
    reply: Reply,
}

/// Creates a child process that serves another socket with a copy of the server, also until the end
/// of the VMs.
pub(crate) type Fork = fn(&mut Server, &UnixStream, Option<BorrowedFd<'_>>) -> io::Result<()>;

impl Server {
    /// Returns a server for this directory, in a process with these privileges.
    pub(crate) fn new(
        directory: OwnedFd,
        access: Access,
        extended_attributes: ExtendedAttributes,
        privileges: Privileges,
    ) -> Self {
        Self {
            access,
            extended_attributes,
            can_change_owners: privileges.can_change_owners,
            nodes: Nodes::new(
                Rc::new(FileReference::of_open_file(directory)),
                privileges.max_descriptors,
            ),
            handles: Handles::new(privileges.max_open_files),
            listings: Listings::new(),
            reply: Reply::new(),
        }
    }

    /// Handles requests until the other end of the socket is closed. `end_of_vms` becomes readable
    /// when all VMs that can use this server have ended.
    ///
    /// # Errors
    ///
    /// Fails if the other end violates the protocol, if the socket fails, or if the VMs have ended
    /// without closing the other end.
    pub(crate) fn serve(
        &mut self,
        socket: &UnixStream,
        end_of_vms: Option<BorrowedFd<'_>>,
        fork: Fork,
    ) -> io::Result<()> {
        let mut socket = VmSocket::new(socket, end_of_vms)?;
        let mut payload = Vec::new();
        let mut reader = FrameReader::new();
        while let Some(frame) = reader.next(socket, &mut payload)? {
            let mut sockets = frame.files.into_iter().map(UnixStream::from);
            let capacity = frame.capacity;
            let frame = match frame.kind {
                FrameKind::Request => self.answer(&payload, capacity, None),
                FrameKind::RequestWithFile => {
                    let shared = self.file_to_share(&payload);
                    let grant = shared.as_ref().map(|(_, grant)| *grant);
                    let frame = self.answer(&payload, capacity, grant);
                    if let Some((file, _)) = shared {
                        let files = [file.as_fd()];
                        let sent = socket.send(|socket| send_with_files(socket, frame, &files))?;
                        frame.get(sent..).unwrap_or_default()
                    } else {
                        frame
                    }
                }
                FrameKind::Restore => {
                    let result = self.restore(&payload);
                    // The state can be large, and no later payload is.
                    payload = Vec::new();
                    socket.write_all(&frame_for_vmm(&status_of(result))?)?;
                    continue;
                }
                FrameKind::Save => {
                    let Some(client) = sockets.next() else {
                        continue;
                    };
                    let state = serde_json::to_vec(&self.save(capacity))?;
                    let client = VmSocket::new(&client, end_of_vms)?;
                    reply_to(client, &frame_for_vmm(&state)?)?;
                    continue;
                }
                FrameKind::Fork => {
                    let Some(client) = sockets.next() else {
                        continue;
                    };
                    let socket_of_child = sockets.next();
                    let socket_of_child = socket_of_child.ok_or_else(|| Errno::MFILE.into());
                    let result = socket_of_child.and_then(|socket| fork(self, &socket, end_of_vms));
                    let result = result.map_err(|error| Errno::from_io_error(&error));
                    let result = result.map_err(|error| error.unwrap_or(Errno::IO));
                    let client = VmSocket::new(&client, end_of_vms)?;
                    reply_to(client, &frame_for_vmm(&status_of(result))?)?;
                    continue;
                }
            };
            socket.write_all(frame)?;
        }
        Ok(())
    }

    /// Returns the numbers of all descriptors that the server uses, other than its socket and those
    /// of the listings, which a forked server does not use.
    pub(crate) fn descriptors(&self) -> BTreeSet<RawFd> {
        let descriptors = self.nodes.descriptors().chain(self.handles.descriptors());
        descriptors.map(AsRawFd::as_raw_fd).collect()
    }

    /// Makes a copy in a forked process independent of the original.
    pub(crate) fn separate(&mut self) {
        self.listings = Listings::new();
        self.handles.separate_directories();
    }

    /// Returns the state, with this maximum size of the nodes in bytes.
    fn save(&mut self, max_nodes_size: usize) -> SavedFiles {
        let (nodes, next_node) = self.nodes.save(max_nodes_size, self.handles.nodes());
        let (handles, next_handle) = self.handles.save();
        SavedFiles {
            next_node,
            next_handle,
            directory: self.nodes.identity_of_root(),
            nodes,
            handles,
        }
    }

    /// Adopts a saved state. An empty state is that of a new guest.
    fn restore(&mut self, state: &[u8]) -> Result<(), Errno> {
        if state.is_empty() {
            return Ok(());
        }
        let state: SavedFiles = serde_json::from_slice(state).map_err(|_| Errno::INVAL)?;
        self.listings = Listings::new();
        self.nodes
            .restore(&state.nodes, state.next_node, state.directory)?;
        self.handles
            .restore(&state.handles, state.next_handle, self.access)
    }

    /// Returns the open file that a request uses, if the device may use it too.
    fn file_to_share(&mut self, request: &[u8]) -> Option<(Rc<OwnedFd>, FileGrant)> {
        let request = request.first_chunk::<{ FileUse::EXAMINED_SIZE }>()?;
        let FileUse::Transfer(transfer) = FileUse::of(request) else {
            return None;
        };
        let (file, flags) = self
            .handles
            .file_to_share(transfer.handle, &mut self.nodes)?;
        // Every system call for a write syncs such a file, and the device needs several of them for
        // a large write.
        let is_synchronous = flags.intersects(handles::SYNCHRONOUS);
        // The server has to remove the capabilities of a program before each write.
        let has_capabilities = self.extended_attributes == ExtendedAttributes::Supported;
        let is_restricted = is_synchronous || has_capabilities || self.writes_keep_privileges();
        let grant = if is_restricted || self.access == Access::ReadOnly {
            FileGrant::Reads
        } else {
            FileGrant::ReadsAndWrites
        };
        Some((file, grant))
    }

    /// Handles a request, and returns the frame with the reply. `grant` is that for the attached
    /// file.
    fn answer(&mut self, request: &[u8], capacity: usize, grant: Option<FileGrant>) -> &[u8] {
        self.reply.begin(capacity, grant);
        let mut arguments = Arguments::new(request);
        let Ok(header) = arguments.take::<RequestHeader>() else {
            return self.reply.finish_empty();
        };
        let Some(operation) = Operation::from_number(header.operation) else {
            // Linux stops using an operation after this error.
            return self.reply.finish(header.unique, Err(Errno::NOSYS));
        };
        let result = match operation {
            Operation::Forget => {
                if let Ok(request) = arguments.take::<fuse::Forget>() {
                    self.nodes.forget(header.node, request.lookups);
                }
                return self.reply.finish_empty();
            }
            Operation::ForgetMany => {
                self.forget_many(arguments);
                return self.reply.finish_empty();
            }
            // Requests are handled in order, so the interrupted one has been answered already.
            Operation::Interrupt => return self.reply.finish_empty(),
            _ if !self.supports(operation) => Err(Errno::NOSYS),
            _ if self.access == Access::ReadOnly && changes_files(operation) => Err(Errno::ROFS),
            operation => self.handle(operation, &header, arguments),
        };
        if let Err(error) = result {
            log::trace!("{operation:?} of node {}: {error}", header.node);
        }
        self.reply.finish(header.unique, result)
    }

    /// Returns whether the server supports an operation. Linux stops using an operation after the
    /// error `ENOSYS`.
    fn supports(&self, operation: Operation) -> bool {
        self.extended_attributes == ExtendedAttributes::Supported
            || !matches!(
                operation,
                Operation::GetExtendedAttribute
                    | Operation::SetExtendedAttribute
                    | Operation::ListExtendedAttributes
                    | Operation::RemoveExtendedAttribute
            )
    }

    /// Handles a request that has a reply.
    fn handle(
        &mut self,
        operation: Operation,
        header: &RequestHeader,
        mut arguments: Arguments<'_>,
    ) -> Result<(), Errno> {
        let node = header.node;
        match operation {
            Operation::Initialize => self.initialize(arguments),
            Operation::Destroy => {
                self.forget_guest();
                Ok(())
            }
            Operation::Lookup => self.look_up(node, arguments),
            Operation::GetAttributes => self.get_attributes(node, arguments),
            Operation::SetAttributes => self.set_attributes(node, arguments),
            Operation::ReadLink => self.read_link(node),
            Operation::SymbolicLink => self.make_symbolic_link(header, arguments),
            Operation::MakeNode => self.make_node(header, arguments),
            Operation::MakeDirectory => self.make_directory(header, arguments),
            Operation::Unlink => self.remove(node, arguments, AtFlags::empty()),
            Operation::RemoveDirectory => self.remove(node, arguments, AtFlags::REMOVEDIR),
            Operation::Rename => {
                let request: fuse::Rename = arguments.take()?;
                self.rename((node, request.directory), arguments, RenameFlags::empty())
            }
            Operation::RenameWithFlags => {
                let request: fuse::RenameWithFlags = arguments.take()?;
                let flags = rename_flags_from_guest(request.flags)?;
                self.rename((node, request.directory), arguments, flags)
            }
            Operation::Link => self.link(node, arguments),
            Operation::Open => self.open(node, arguments),
            Operation::Create => self.create(header, arguments),
            Operation::Read => self.read(arguments),
            Operation::Write => self.write(arguments),
            Operation::FileSystemStatus => self.file_system_status(node),
            Operation::Release | Operation::ReleaseDirectory => self.release(arguments),
            Operation::Synchronize | Operation::SynchronizeDirectory => self.synchronize(arguments),
            Operation::SynchronizeFileSystem => self.synchronize_file_system(),
            Operation::OpenDirectory => self.open_directory(node),
            Operation::ReadDirectory => self.read_directory(node, arguments, Detail::Name),
            Operation::ReadDirectoryPlus => {
                self.read_directory(node, arguments, Detail::Attributes)
            }
            Operation::GetExtendedAttribute => self.get_extended_attribute(node, arguments),
            Operation::SetExtendedAttribute => self.set_extended_attribute(node, arguments),
            Operation::ListExtendedAttributes => self.list_extended_attributes(header, arguments),
            Operation::RemoveExtendedAttribute => self.remove_extended_attribute(node, arguments),
            Operation::Allocate => self.allocate(arguments),
            Operation::Seek => self.seek(arguments),
            // These operations have no reply, and were handled before.
            Operation::Forget | Operation::ForgetMany | Operation::Interrupt => Ok(()),
        }
    }

    /// `FUSE_INIT`
    fn initialize(&mut self, mut arguments: Arguments<'_>) -> Result<(), Errno> {
        let request: fuse::Initialize = arguments.take()?;
        if request.major != fuse::MAJOR || request.minor < fuse::OLDEST_MINOR {
            log::warn!(
                "a guest speaks FUSE {}.{}, which is not supported",
                request.major,
                request.minor
            );
            return Err(Errno::PROTO);
        }
        self.forget_guest();
        let accepted = match self.extended_attributes {
            ExtendedAttributes::Supported => capabilities::ACCEPTED,
            // Without attributes, the guest removes the set-user-ID bits itself.
            ExtendedAttributes::Unsupported => {
                capabilities::ACCEPTED & !capabilities::HANDLE_KILL_PRIVILEGES
            }
        };
        let max_pages = crate::frame::MAX_CONTENT / PAGE_SIZE;
        self.reply.push(&fuse::Initialized {
            major: fuse::MAJOR,
            minor: fuse::MINOR,
            max_readahead: request.max_readahead,
            capabilities: request.capabilities & accepted,
            max_background: MAX_BACKGROUND,
            congestion_threshold: MAX_BACKGROUND / 4 * 3,
            max_write: crate::frame::MAX_CONTENT,
            time_granularity: 1,
            max_pages: u16::try_from(max_pages).unwrap_or(u16::MAX),
            ..Default::default()
        });
        Ok(())
    }

    /// Removes all nodes and handles after the guest has unmounted the directory or restarted.
    fn forget_guest(&mut self) {
        self.nodes.clear();
        self.handles.clear();
        self.listings = Listings::new();
    }

    /// `FUSE_BATCH_FORGET`
    fn forget_many(&mut self, mut arguments: Arguments<'_>) {
        let Ok(request) = arguments.take::<fuse::ForgetMany>() else {
            return;
        };
        for _ in 0..request.count {
            let Ok(entry) = arguments.take::<fuse::ForgetOne>() else {
                return;
            };
            self.nodes.forget(entry.node, entry.lookups);
        }
    }
}

/// Sends a reply over a socket of its own. The VM closes this socket if it no longer waits, for
/// example because the file system is slow. The server then continues with the next frame. It fails
/// only if the VMs have ended.
fn reply_to(mut client: VmSocket<'_>, frame: &[u8]) -> io::Result<()> {
    match client.write_all(frame) {
        Err(error) if error.kind() == ErrorKind::ConnectionAborted => Err(error),
        Err(error) => {
            log::warn!("the VM has not waited for the file server of a shared directory: {error}");
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

/// Returns the payload of a reply that contains only a success or an error.
fn status_of(result: Result<(), Errno>) -> [u8; 4] {
    result.err().map_or(0, Errno::raw_os_error).to_ne_bytes()
}

/// Returns whether an operation changes the shared directory. `open` checks its flags itself.
fn changes_files(operation: Operation) -> bool {
    match operation {
        Operation::SetAttributes
        | Operation::SymbolicLink
        | Operation::MakeNode
        | Operation::MakeDirectory
        | Operation::Unlink
        | Operation::RemoveDirectory
        | Operation::Rename
        | Operation::RenameWithFlags
        | Operation::Link
        | Operation::Write
        | Operation::Create
        | Operation::SetExtendedAttribute
        | Operation::RemoveExtendedAttribute
        | Operation::Allocate => true,
        Operation::Lookup
        | Operation::Forget
        | Operation::GetAttributes
        | Operation::ReadLink
        | Operation::Open
        | Operation::Read
        | Operation::FileSystemStatus
        | Operation::GetExtendedAttribute
        | Operation::ListExtendedAttributes
        | Operation::Release
        | Operation::Synchronize
        | Operation::Initialize
        | Operation::OpenDirectory
        | Operation::ReadDirectory
        | Operation::ReleaseDirectory
        | Operation::SynchronizeDirectory
        | Operation::Interrupt
        | Operation::Destroy
        | Operation::ForgetMany
        | Operation::ReadDirectoryPlus
        | Operation::Seek
        | Operation::SynchronizeFileSystem => false,
    }
}

#[cfg(test)]
mod tests;
