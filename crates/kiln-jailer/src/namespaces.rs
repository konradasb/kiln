//! Namespaces of a jailed process.
//!
//! The process stays in the PID namespace of its caller. Only children can be in a new one, so the
//! process ID would change. Other processes are out of reach anyway if the user of the jail has no
//! other processes.

use std::fs::File;
use std::io;

use nix::sched::{CloneFlags, setns, unshare};

use crate::{JailError, JailNetwork};

/// Moves this process into new mount, UTS and IPC namespaces, and into the given network namespace.
pub(crate) fn enter(network: &JailNetwork) -> Result<(), JailError> {
    let mut own = CloneFlags::CLONE_NEWNS | CloneFlags::CLONE_NEWIPC | CloneFlags::CLONE_NEWUTS;
    match network {
        JailNetwork::Empty => own |= CloneFlags::CLONE_NEWNET,
        JailNetwork::Namespace(path) => {
            let refused = |source: io::Error| JailError::Namespace {
                namespace: format!("the network namespace {}", path.display()),
                source,
            };
            let namespace = File::open(path).map_err(refused)?;
            setns(namespace, CloneFlags::CLONE_NEWNET).map_err(|error| refused(error.into()))?;
        }
    }
    unshare(own).map_err(|error| JailError::Namespace {
        namespace: "new namespaces".to_owned(),
        source: error.into(),
    })
}
