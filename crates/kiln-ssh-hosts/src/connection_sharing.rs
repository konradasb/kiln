//! The directory of the sockets through which `ssh` shares its connections.
//!
//! A command sends several requests, each through an `ssh` process of its own. With one connection
//! per process, each of them would authenticate the user again. `ssh` can instead keep the first
//! connection in a background process, which listens on a socket and exits when it has been idle
//! for some time.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::{env, fs, io};

/// The name of a socket: `ssh` replaces it with a hash of the user, the host, the port and the jump
/// hosts.
const SOCKET: &str = "%C";

/// The length of a hash in hexadecimal digits.
const HASH_LENGTH: usize = 40;

/// The length of the suffix that `ssh` adds until the new socket is ready.
const SUFFIX_LENGTH: usize = 17;

/// The maximum length of the path of a socket on macOS, which is less than on Linux.
const MAX_PATH_LENGTH: usize = 103;

/// Returns the path of the sockets as a value of the option `ControlPath`, and creates their
/// directory. Without a usable directory, each process has a connection of its own.
pub(crate) fn control_path() -> Option<String> {
    let path = path_in(&directory(|name| env::var_os(name).map(PathBuf::from))?)?;
    let directory = Path::new(&path).parent()?;
    match create(directory) {
        Ok(()) => Some(path),
        Err(error) => {
            let directory = directory.display();
            log::debug!("SSH connections are not shared: cannot use {directory}: {error}");
            None
        }
    }
}

/// Returns the directory: in the runtime directory of the user, or else in the cache.
fn directory(variable: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let variable = |name| variable(name).filter(|path| path.is_absolute());
    if let Some(runtime) = variable("XDG_RUNTIME_DIR") {
        // The directory `kiln` contains the VMs.
        return Some(runtime.join("kiln-ssh"));
    }
    let cache = variable("XDG_CACHE_HOME");
    let cache = cache.or_else(|| Some(variable("HOME")?.join(".cache")))?;
    Some(cache.join("kiln/ssh"))
}

/// Returns the path of the sockets in a directory, or nothing if `ssh` could not use it: because
/// the path is too long for a socket, or has characters with a meaning in the configuration of
/// `ssh`.
fn path_in(directory: &Path) -> Option<String> {
    let text = directory.to_str()?;
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte);
    let length = directory.as_os_str().as_bytes().len();
    let length = length.checked_add(1 + HASH_LENGTH + SUFFIX_LENGTH)?;
    let is_usable = text.bytes().all(is_plain) && length <= MAX_PATH_LENGTH;
    is_usable.then(|| format!("{text}/{SOCKET}"))
}

/// Creates the directory. Whoever can connect to the sockets can use the hosts of the user, so only
/// the user may open the directory. This fails if it belongs to another user.
fn create(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(directory)?;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_is_private_to_the_user() {
        let of = |variables: &[(&str, &str)]| {
            directory(|name| {
                let mut variables = variables.iter();
                let (_, value) = variables.find(|(other, _)| *other == name)?;
                Some(value.into())
            })
        };
        let home = ("HOME", "/home/a");
        assert_eq!(of(&[home]), Some("/home/a/.cache/kiln/ssh".into()));
        let runtime = ("XDG_RUNTIME_DIR", "/run/user/1");
        assert_eq!(of(&[home, runtime]), Some("/run/user/1/kiln-ssh".into()));
        let relative = ("XDG_RUNTIME_DIR", "run");
        assert_eq!(of(&[home, relative]), of(&[home]));
        assert_eq!(of(&[]), None);

        let path = env::temp_dir().join(format!("kiln-ssh-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        create(&path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn a_path_that_ssh_would_misread_is_not_used() {
        let path = |text: &str| path_in(Path::new(text));
        assert_eq!(path("/run/a"), Some("/run/a/%C".to_owned()));
        for wrong in ["/run/a b", "/run/%h", "/run/\"", "/run/$HOME"] {
            assert_eq!(path(wrong), None, "{wrong}");
        }
        let longest = "/".repeat(MAX_PATH_LENGTH - 1 - HASH_LENGTH - SUFFIX_LENGTH);
        assert!(path(&longest).is_some());
        assert_eq!(path(&format!("{longest}a")), None);
    }
}
