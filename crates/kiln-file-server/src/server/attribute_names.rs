//! Names of extended attributes on the host.
//!
//! The host gives a meaning to some attributes. For example, `security.capability` grants
//! privileges to a program, and `trusted.overlay.*` controls an overlay file system. A guest must
//! not set them on files of the host, but needs them for its own programs and overlays. The server
//! therefore stores them under other names, which have no meaning on the host:
//!
//! | Guest | Host |
//! |---|---|
//! | `user.NAME` | `user.NAME` |
//! | `trusted.NAME`, `security.NAME` | `user.kiln.trusted.NAME`, `user.kiln.security.NAME` |
//! | `user.kiln.NAME` | `user.kiln.user.kiln.NAME` |
//! | `system.NAME`, such as POSIX ACLs | not supported |
//!
//! The last mapping prevents a forgery: without it, an unprivileged process of the guest could
//! write `user.kiln.security.capability`, and thus give privileges to its own program.

use std::borrow::Cow;
use std::ffi::{CStr, CString};

use rustix::io::Errno;

/// The start of the host name of each renamed attribute.
const PREFIX: &[u8] = b"user.kiln.";

/// The start of the names of attributes that only a privileged process of a guest can see.
const TRUSTED: &[u8] = b"trusted.";

/// The host name of `security.capability`, the capabilities of a program.
pub(super) const CAPABILITIES: &CStr = c"user.kiln.security.capability";

/// Returns whether an attribute with this name in the guest has another name on the host.
fn is_renamed(name: &[u8]) -> bool {
    [TRUSTED, b"security.", PREFIX]
        .iter()
        .any(|start| name.starts_with(start))
}

/// Returns the name on the host of an attribute of the guest.
///
/// # Errors
///
/// Fails if the server does not support attributes of this kind.
pub(super) fn on_host(name: &CStr) -> Result<Cow<'_, CStr>, Errno> {
    let bytes = name.to_bytes();
    if is_renamed(bytes) {
        let renamed = CString::new([PREFIX, bytes].concat()).map_err(|_| Errno::INVAL)?;
        return Ok(Cow::Owned(renamed));
    }
    if bytes.starts_with(b"user.") {
        return Ok(Cow::Borrowed(name));
    }
    Err(Errno::OPNOTSUPP)
}

/// Returns the name in the guest of an attribute on the host, or `None` if the guest does not see
/// it.
pub(super) fn in_guest(name: &[u8]) -> Option<&[u8]> {
    match name.strip_prefix(PREFIX) {
        Some(name) => is_renamed(name).then_some(name),
        None => name.starts_with(b"user.").then_some(name),
    }
}

/// Returns whether only a privileged process of the guest can see the attribute with this name.
pub(super) fn is_privileged(name: &[u8]) -> bool {
    name.starts_with(TRUSTED)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn attributes_with_a_meaning_on_the_host_are_renamed() {
        for (guest, host) in [
            (c"user.a", c"user.a"),
            (c"user.kilns", c"user.kilns"),
            (
                c"trusted.overlay.opaque",
                c"user.kiln.trusted.overlay.opaque",
            ),
            (c"security.capability", CAPABILITIES),
            (CAPABILITIES, c"user.kiln.user.kiln.security.capability"),
        ] {
            assert_eq!(on_host(guest).unwrap().as_ref(), host);
            assert_eq!(in_guest(host.to_bytes()), Some(guest.to_bytes()));
        }
        for name in [c"system.posix_acl_access", c"other.a", c"user", c""] {
            assert_eq!(on_host(name), Err(Errno::OPNOTSUPP), "{name:?}");
        }
    }

    #[test]
    fn attributes_of_the_host_are_hidden() {
        for name in [
            "security.capability",
            "trusted.overlay.opaque",
            "system.posix_acl_access",
            // The server never writes these names.
            "user.kiln.user.a",
            "user.kiln.a",
        ] {
            assert_eq!(in_guest(name.as_bytes()), None, "{name}");
        }
    }

    proptest! {
        /// Two attributes of a guest never share a name on the host, and the host names never have
        /// a meaning there.
        #[test]
        fn the_renaming_is_reversible(
            name in "(user\\.|kiln\\.|trusted\\.|security\\.|system\\.){0,4}[a-z.]{0,4}",
        ) {
            let guest = CString::new(name.clone()).unwrap();
            if let Ok(host) = on_host(&guest) {
                prop_assert!(host.to_bytes().starts_with(b"user."));
                prop_assert_eq!(in_guest(host.to_bytes()), Some(guest.to_bytes()));
            }
            if let Some(guest) = in_guest(name.as_bytes()) {
                let guest = CString::new(guest).unwrap();
                let host = on_host(&guest).unwrap();
                prop_assert_eq!(host.to_bytes(), name.as_bytes());
            }
        }
    }
}
