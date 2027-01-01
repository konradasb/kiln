//! The children of a VM, and the result of a fork.

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use kiln_api::{HostProcess, NewNetwork, Vm};
use kiln_spec::Metadata;
use kiln_units::ByteSize;

use crate::{Client, Error};

/// A VM that [`Client::fork`] creates.
#[derive(Debug)]
pub struct Child {
    /// The name of the child.
    pub name: String,
    /// The path of the Unix socket on which the child serves its API. The fork creates this socket,
    /// and removes it if there is no such child in the end. After that the caller has to remove it.
    pub socket: PathBuf,
    /// The path of the Unix socket for connections to the guest. A child needs one if its parent
    /// has vsock. It is created and removed like [`socket`](Self::socket).
    pub vsock_socket: Option<PathBuf>,
    /// The vsock CID of the guest. The default is a random one.
    pub cid: Option<u32>,
    /// The networks of the child, keyed by the ID of the network card: one for each card of the
    /// parent.
    pub networks: BTreeMap<String, ChildNetwork>,
    /// The overlays of the child, keyed by disk ID.
    ///
    /// By default an overlay has the same kind as that of the parent: a temporary one in the same
    /// directory, or a file beside the old one, such as `web.overlay.1`. This program must be able
    /// to read the old one, and checks that the file is an overlay, because the process of the
    /// parent reports the location. If you do not trust its guest, specify the locations yourself.
    pub disks: BTreeMap<String, OverlayLocation>,
    /// The metadata document of the child. The default is that of the parent.
    pub metadata: Option<Metadata>,
    /// The standard input of the child's process. The default is that of the parent.
    pub stdin: Option<OwnedFd>,
    /// The standard output of the child's process, which receives the console output of the guest
    /// if the parent has a console. The default is that of the parent.
    pub stdout: Option<OwnedFd>,
    /// The standard error of the child's process, which receives Kiln's log. The default is that of
    /// the parent.
    pub stderr: Option<OwnedFd>,
    /// How much of the newest output to keep, if the standard output is a file. The default is all
    /// of it.
    pub keep_output: Option<ByteSize>,
}

impl Child {
    /// Returns a child with a name and an API socket, and the defaults for everything else.
    #[must_use]
    pub fn new(name: impl Into<String>, socket: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            socket: socket.into(),
            vsock_socket: None,
            cid: None,
            networks: BTreeMap::new(),
            disks: BTreeMap::new(),
            metadata: None,
            stdin: None,
            stdout: None,
            stderr: None,
            keep_output: None,
        }
    }
}

/// The network of a child's network card. The guest keeps its addresses, so this must be a
/// different network from that of the parent.
#[derive(Debug)]
pub enum ChildNetwork {
    /// The name of a tap device in the network namespace of the calling thread. The fork opens it.
    Tap(String),
    /// An open network, such as a tap device from another namespace or a connection to passt.
    Open(NewNetwork<OwnedFd>),
}

/// The location of an overlay, which determines its lifetime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverlayLocation {
    /// A file, which exists until it is removed.
    File(PathBuf),
    /// An unnamed file on the file system of this directory. It is removed with the VM.
    Temporary(PathBuf),
}

/// The options of [`Client::fork`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ForkOptions {
    /// Whether the children run after the fork.
    pub children: ChildState,
    /// The new overlays of the parent, keyed by disk ID. What the guest has written so far becomes
    /// a layer that all of the VMs share. The defaults are those of [`Child::disks`].
    pub overlays: BTreeMap<String, OverlayLocation>,
}

/// The state of the children after a fork.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ChildState {
    /// The guests run at once.
    #[default]
    Running,
    /// The guests are paused until [`Client::resume`].
    Paused,
}

/// The result of [`Client::fork`].
#[derive(Debug)]
#[non_exhaustive]
pub struct ForkedVms {
    /// The current state of the parent. Its disks have new overlays if the guest had written
    /// anything.
    pub vm: Vm,
    /// The children, in the order of the request. An error is the reason why the host refused to
    /// create the process of a child, and there is no such VM then.
    pub children: Vec<Result<ChildVm, Error>>,
}

/// A child after the fork.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ChildVm {
    /// The name of the child.
    pub name: String,
    /// A client of the child's process. The first request waits until the VM is ready.
    pub client: Client,
    /// The process of the child.
    pub process: HostProcess,
}
