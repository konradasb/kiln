//! The identity of a host across restarts.
//!
//! Two hosts can share a home directory, and thus the records of their VMs. Both also have the same
//! runtime directory, such as `/run/user/1000`.

use std::fs;

use kiln_oci_image::Digest;

/// The file with the random ID that the installation of the operating system has created.
const MACHINE_ID: &str = "/etc/machine-id";

/// A text that distinguishes the identity from those that other programs derive from the ID.
const PURPOSE: &str = "kiln VM record";

/// Returns the identity of this host, or `None` if it has no ID, as in some containers.
///
/// The manual of `machine-id` requires a hash of the ID in files that other hosts can see.
pub(super) fn of_this_host() -> Option<String> {
    let id = fs::read_to_string(MACHINE_ID).ok()?;
    let id = id.trim_end();
    // The file is empty in images of operating systems, until their first boot.
    (!id.is_empty()).then(|| Digest::of(format!("{PURPOSE}\0{id}").as_bytes()).to_string())
}
