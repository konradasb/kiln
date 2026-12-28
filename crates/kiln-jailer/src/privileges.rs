//! Resource limits, and the permanent loss of all privileges.

use std::io;

use kiln_units::ByteSize;
use rustix::process::{Resource, Rlimit, setrlimit};
use rustix::thread::{
    CapabilitySet, Gid, Uid, capability_is_in_bounding_set, clear_ambient_capability_set,
    remove_capability_from_bounding_set, set_no_new_privs, set_thread_groups, set_thread_res_gid,
    set_thread_res_uid,
};

use crate::{JailError, JailUser, ProcessLimits};

/// Sets the resource limits of this process, which also apply after `exec`.
pub(crate) fn limit(limits: ProcessLimits) -> Result<(), JailError> {
    let limits = [
        (Resource::Core, Some(0)),
        (Resource::Nofile, Some(limits.open_files)),
        (Resource::Fsize, limits.file_size.map(ByteSize::as_u64)),
    ];
    for (resource, limit) in limits {
        if limit.is_some() {
            let limit = Rlimit {
                current: limit,
                maximum: limit,
            };
            setrlimit(resource, limit).map_err(refused("set the resource limits"))?;
        }
    }
    Ok(())
}

/// Removes the limit for locked memory. The kernel locks all of the guest memory for a PCI device,
/// and the control group still limits it.
pub(crate) fn allow_locked_memory() -> Result<(), JailError> {
    let unlimited = Rlimit {
        current: None,
        maximum: None,
    };
    setrlimit(Resource::Memlock, unlimited).map_err(refused("remove the limit for locked memory"))
}

/// Changes to the given user without any capabilities. No program that the process executes later
/// can gain privileges.
///
/// Only the calling thread changes. Other threads do not survive the following `exec`.
pub(crate) fn drop_all(user: JailUser) -> Result<(), JailError> {
    clear_ambient_capability_set().map_err(refused("drop the ambient capabilities"))?;
    for capability in CapabilitySet::all().iter() {
        // An older kernel does not know all capabilities, and returns an error for unknown ones.
        if capability_is_in_bounding_set(capability) == Ok(true) {
            remove_capability_from_bounding_set(capability)
                .map_err(refused("drop the capabilities"))?;
        }
    }
    let group = Gid::from_raw(user.group_id);
    let user = Uid::from_raw(user.user_id);
    set_thread_groups(&[]).map_err(refused("drop the supplementary groups"))?;
    set_thread_res_gid(group, group, group).map_err(refused("change to the group"))?;
    // The kernel clears the effective, permitted and ambient sets when no user ID is root any more.
    // The inheritable set remains, but has no effect: it adds a capability only for a program whose
    // file has the same inheritable capability, and `no_new_privs` disables the capabilities of
    // files.
    set_thread_res_uid(user, user, user).map_err(refused("change to the user"))?;
    set_no_new_privs(true).map_err(refused("set no_new_privs"))
}

/// Returns the error for an operation that the host refused.
fn refused<E: Into<io::Error>>(action: &'static str) -> impl FnOnce(E) -> JailError {
    move |source| JailError::Privileges {
        action,
        source: source.into(),
    }
}
