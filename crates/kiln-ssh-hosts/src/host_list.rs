//! The list of the hosts that a user has added.
//!
//! The list is a JSON file, which users and other programs can also write:
//!
//! ```json
//! {
//!   "hosts": {
//!     "fra1": { "destination": "root@10.0.0.2" }
//!   }
//! }
//! ```

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::{env, process};

use kiln_error_codes::ErrorCode;
use kiln_spec::check_name;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{Destination, Host, SshProgram};

/// The maximum size of the file in bytes.
const MAX_SIZE: u64 = 1 << 20;

/// The hosts of a user.
#[derive(Clone, Debug)]
pub struct HostList {
    /// The path of the file, which may not exist.
    path: PathBuf,
    /// The content of the file.
    document: Document,
    /// The program for connections to the hosts.
    ssh: SshProgram,
}

/// The content of the file. An unknown field is an error, because the next change would remove it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    /// The hosts by their names.
    hosts: BTreeMap<String, Entry>,
}

/// A host in the file.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    /// The address for `ssh`.
    destination: Destination,
}

/// The error for a list or one of its hosts.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum HostListError {
    /// The file cannot be read or written.
    #[error("cannot use the host list {}: {source}", path.display())]
    NotUsable {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The environment does not have the home directory of the user.
    #[error("cannot determine the path of the host list, because `HOME` is not set")]
    NoHome,
    /// The list has no host with this name.
    #[error("there is no host `{0}`")]
    NoSuchHost(String),
    /// The list already has another host with this name.
    #[error("the host `{name}` already exists, with the destination `{destination}`")]
    Exists {
        /// The name.
        name: String,
        /// The destination of the existing host.
        destination: Destination,
    },
    /// The name is invalid.
    #[error("`{0}` is not a valid name of a host")]
    InvalidName(String),
}

impl HostListError {
    /// Returns the code of the error.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NoSuchHost(_) => ErrorCode::HostNotFound,
            Self::NotUsable { .. } | Self::NoHome => ErrorCode::HostListNotUsable,
            Self::Exists { .. } | Self::InvalidName(_) => ErrorCode::InvalidValue,
        }
    }

    /// Returns the fix of the error, if there is a more specific one than on the page of its code.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::NoSuchHost(name) => Some(format!(
                "add it with `kiln host add {name} USER@ADDRESS`, or list the hosts with `kiln \
                 host ls`"
            )),
            Self::Exists { name, .. } => Some(format!(
                "choose another name, or remove the host with `kiln host rm {name}`"
            )),
            Self::InvalidName(_) => Some(
                "use letters, digits, `-`, `_` and `.`, and begin with a letter or a digit"
                    .to_owned(),
            ),
            Self::NotUsable { .. } | Self::NoHome => None,
        }
    }
}

/// Returns the directory with the configuration of Kiln for the current user, or nothing if the
/// environment has no home directory.
#[must_use]
pub fn configuration_directory() -> Option<PathBuf> {
    let variable = |name| env::var_os(name).filter(|value| !value.is_empty());
    let configuration = variable("XDG_CONFIG_HOME").map(PathBuf::from);
    let configuration =
        configuration.or_else(|| Some(PathBuf::from(variable("HOME")?).join(".config")))?;
    Some(configuration.join("kiln"))
}

impl HostList {
    /// Reads the list of the current user: `hosts.json` in the
    /// [configuration directory](configuration_directory). The list is empty if there is no file.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or is invalid.
    pub fn of_user() -> Result<Self, HostListError> {
        let directory = configuration_directory().ok_or(HostListError::NoHome)?;
        Self::read(directory.join("hosts.json"), SshProgram::of_user())
    }

    /// Reads the list in a file, and uses this program for connections. The list is empty if there
    /// is no file.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or is invalid.
    pub fn read(path: impl Into<PathBuf>, ssh: SshProgram) -> Result<Self, HostListError> {
        let path = path.into();
        let document = Document::read(&path).map_err(|source| not_usable(&path, source))?;
        Ok(Self {
            path,
            document,
            ssh,
        })
    }

    /// Returns the hosts, sorted by name.
    #[must_use]
    pub fn hosts(&self) -> Vec<Host> {
        let entries = self.document.hosts.iter();
        entries
            .map(|(name, entry)| self.host_of(name, entry))
            .collect()
    }

    /// Returns whether the list has a host with this name.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.document.hosts.contains_key(name)
    }

    /// Returns the host with this name.
    ///
    /// # Errors
    ///
    /// Fails if there is no such host.
    pub fn host(&self, name: &str) -> Result<Host, HostListError> {
        let entry = self.document.hosts.get(name);
        let entry = entry.ok_or_else(|| HostListError::NoSuchHost(name.to_owned()))?;
        Ok(self.host_of(name, entry))
    }

    /// Adds a host, and writes the file. This opens no connection. An identical host is no error.
    ///
    /// # Errors
    ///
    /// Fails if the name is invalid or belongs to another host, or if the file cannot be written.
    pub fn add(&mut self, name: &str, destination: Destination) -> Result<(), HostListError> {
        check_name(name).map_err(|_| HostListError::InvalidName(name.to_owned()))?;
        self.change(|document| match document.hosts.get(name) {
            Some(entry) if entry.destination != destination => Err(HostListError::Exists {
                name: name.to_owned(),
                destination: entry.destination.clone(),
            }),
            _ => {
                let entry = Entry { destination };
                document.hosts.insert(name.to_owned(), entry);
                Ok(())
            }
        })
    }

    /// Removes hosts, and writes the file. The hosts themselves are not affected.
    ///
    /// # Errors
    ///
    /// Fails if there is no host with one of the names, or if the file cannot be written. The list
    /// is then unchanged.
    pub fn remove(&mut self, names: &[impl AsRef<str>]) -> Result<(), HostListError> {
        self.change(|document| {
            names.iter().map(AsRef::as_ref).try_for_each(|name| {
                let removed = document.hosts.remove(name).map(drop);
                removed.ok_or_else(|| HostListError::NoSuchHost(name.to_owned()))
            })
        })
    }

    /// Returns the host of an entry.
    fn host_of(&self, name: &str, entry: &Entry) -> Host {
        Host::new(name, entry.destination.clone(), self.ssh.clone())
    }

    /// Changes the current content of the file. Several processes can do this at the same time.
    fn change(
        &mut self,
        change: impl FnOnce(&mut Document) -> Result<(), HostListError>,
    ) -> Result<(), HostListError> {
        let failed = |source| not_usable(&self.path, source);
        // A new file replaces a link, but not the file to which the link refers.
        let path = fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let directory = path.parent().unwrap_or(Path::new("/"));
        fs::create_dir_all(directory).map_err(failed)?;
        let lock = File::open(directory).map_err(failed)?;
        lock.lock().map_err(failed)?;
        let mut document = Document::read(&path).map_err(failed)?;
        change(&mut document)?;
        document.write(&path).map_err(failed)?;
        self.document = document;
        Ok(())
    }
}

/// Returns the error for a file.
fn not_usable(path: &Path, source: io::Error) -> HostListError {
    HostListError::NotUsable {
        path: path.to_owned(),
        source,
    }
}

impl Document {
    /// Reads a file. The document is empty if the file does not exist.
    fn read(path: &Path) -> io::Result<Self> {
        let file = match File::open(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            file => file?,
        };
        let mut text = String::new();
        let size = file
            .take(MAX_SIZE.saturating_add(1))
            .read_to_string(&mut text)?;
        if u64::try_from(size).is_ok_and(|size| size > MAX_SIZE) {
            return Err(io::Error::other("the file is larger than 1 MiB"));
        }
        let document: Self = serde_json::from_str(&text)?;
        for name in document.hosts.keys() {
            check_name(name)
                .map_err(|error| io::Error::other(format!("host `{name}`: {error}")))?;
        }
        Ok(document)
    }

    /// Writes a file. Another process sees either the previous or the new content.
    fn write(&self, path: &Path) -> io::Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        let new = path.with_extension(format!("{}.new", process::id()));
        let written = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)
            .and_then(|mut file| {
                file.write_all(text.as_bytes())?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&new, path));
        if written.is_err() {
            // The first error is the cause.
            let _ = fs::remove_file(&new);
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    /// A file in a new directory, which is removed on drop.
    struct TestFile(PathBuf);

    impl TestFile {
        fn new(name: &str) -> Self {
            let directory = env::temp_dir().join(format!("kiln-hosts-{name}-{}", process::id()));
            Self(directory.join("kiln/hosts.json"))
        }

        fn list(&self) -> Result<HostList, HostListError> {
            HostList::read(&self.0, SshProgram::at("ssh"))
        }

        fn with_text(self, text: &str) -> Self {
            fs::create_dir_all(self.0.parent().unwrap()).unwrap();
            fs::write(&self.0, text).unwrap();
            self
        }
    }

    impl Drop for TestFile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.ancestors().nth(2).unwrap());
        }
    }

    fn destination(text: &str) -> Destination {
        text.parse().unwrap()
    }

    #[test]
    fn hosts_are_added_and_removed() {
        let file = TestFile::new("change");
        let mut list = file.list().unwrap();
        assert!(list.hosts().is_empty());
        list.add("fra2", destination("fra2.example")).unwrap();
        list.add("fra1", destination("root@10.0.0.2")).unwrap();
        list.add("fra1", destination("root@10.0.0.2")).unwrap();
        let error = list.add("fra1", destination("root@10.0.0.3")).unwrap_err();
        assert!(matches!(error, HostListError::Exists { .. }), "{error}");

        let list = file.list().unwrap();
        let hosts = list.hosts();
        let names: Vec<_> = hosts.iter().map(Host::name).collect();
        assert_eq!(names, ["fra1", "fra2"]);
        assert_eq!(
            list.host("fra1").unwrap().destination().as_str(),
            "root@10.0.0.2"
        );
        let error = list.host("fra").unwrap_err();
        assert!(matches!(error, HostListError::NoSuchHost(_)), "{error}");

        let mut list = list;
        list.remove(&["fra1", "other"]).unwrap_err();
        assert!(file.list().unwrap().contains("fra1"));
        list.remove(&["fra1"]).unwrap();
        assert!(!file.list().unwrap().contains("fra1"));
        let directory = fs::read_dir(file.0.parent().unwrap()).unwrap();
        assert_eq!(directory.count(), 1);
    }

    #[test]
    fn names_that_look_like_options_or_paths_are_refused() {
        let mut list = TestFile::new("names").list().unwrap();
        for name in ["", "-v", ".", "..", "a/b", "a b", "a:b"] {
            let error = list.add(name, destination("fra1")).unwrap_err();
            assert!(matches!(error, HostListError::InvalidName(_)), "{error}");
        }
    }

    #[test]
    fn simultaneous_changes_are_not_lost() {
        let file = TestFile::new("threads");
        thread::scope(|scope| {
            for number in 0..8 {
                let mut list = file.list().unwrap();
                scope.spawn(move || {
                    list.add(&format!("host{number}"), destination("fra1"))
                        .unwrap();
                });
            }
        });
        assert_eq!(file.list().unwrap().hosts().len(), 8);
    }

    #[test]
    fn a_link_to_the_file_remains() {
        let file = TestFile::new("link").with_text(r#"{"hosts": {}}"#);
        let link = file.0.with_file_name("link.json");
        std::os::unix::fs::symlink(&file.0, &link).unwrap();
        let mut list = HostList::read(&link, SshProgram::at("ssh")).unwrap();
        list.add("fra1", destination("fra1")).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(file.list().unwrap().contains("fra1"));
    }

    #[test]
    fn an_invalid_file_is_an_error() {
        for text in [
            "",
            "{}",
            r#"{"hosts": {"fra1": {}}}"#,
            r#"{"hosts": {"fra1": {"destination": "-oProxyCommand=id"}}}"#,
            r#"{"hosts": {"-v": {"destination": "fra1"}}}"#,
            r#"{"hosts": {"fra1": {"destination": "fra1", "port": 22}}}"#,
        ] {
            let file = TestFile::new("invalid").with_text(text);
            let error = file.list().unwrap_err();
            assert_eq!(
                error.code(),
                ErrorCode::HostListNotUsable,
                "{text}: {error}"
            );
        }
    }
}
