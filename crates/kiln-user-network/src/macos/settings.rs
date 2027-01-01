//! The configuration of a gvproxy process, in a temporary directory that only this user can read.
//! gvproxy reads the files during its start, so the directory lives only until then. If Kiln is
//! killed before, the next start of a gvproxy removes the directory.

use std::env;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process;

use kiln_net::FrameStream;
use kiln_spec::{NetworkSpec, PortProtocol, PublishedPort};
use rustix::io::Errno;
use rustix::process::{Pid, test_kill_process};
use serde_json::{Map, Value, json};

/// The network of the guest. gvproxy requires more addresses than the /30 network that the guest
/// configures. The additional ones lead nowhere.
const SUBNET: &str = "198.18.0.0/29";

/// The address that gvproxy treats as the host.
const HOST_ADDRESS: &str = "198.18.0.6";

/// An address that no connection can reach. macOS has no route to it.
const NOWHERE: &str = "0.0.0.1";

/// The beginning of the name of each directory. The ID of the process and random digits follow.
const PREFIX: &str = "kiln-network-";

/// The files with the settings. Dropping them removes the directory.
#[derive(Debug)]
pub(super) struct Settings {
    /// The path of the directory without symbolic links.
    directory: PathBuf,
}

impl Settings {
    /// Writes the settings for a network that publishes these ports.
    pub(super) fn new(ports: &[PublishedPort]) -> io::Result<Self> {
        let parent = env::temp_dir();
        remove_abandoned(&parent);
        let name = format!("{PREFIX}{}-{}", process::id(), random_text()?);
        let directory = parent.join(name);
        DirBuilder::new().mode(0o700).create(&directory)?;
        let mut settings = Self { directory };
        settings.directory = settings.directory.canonicalize()?;
        write_file(&settings.configuration(), &configuration(ports).to_string())?;
        write_file(&settings.token(), &random_text()?)?;
        Ok(settings)
    }

    /// Returns the path of the directory.
    pub(super) fn directory(&self) -> &Path {
        &self.directory
    }

    /// Returns the path of the configuration.
    pub(super) fn configuration(&self) -> PathBuf {
        self.directory.join("configuration")
    }

    /// Returns the path of the file with the token.
    pub(super) fn token(&self) -> PathBuf {
        self.directory.join("token")
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        // The system also removes old files of this directory.
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// Removes the directories of processes that no longer exist. Errors have no effect on the new
/// directory, and the system also removes old files.
fn remove_abandoned(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().and_then(owner).is_some_and(has_ended) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Returns the process that has created the directory with this name, if it is one of Kiln.
fn owner(name: &str) -> Option<Pid> {
    let (process, _) = name.strip_prefix(PREFIX)?.split_once('-')?;
    Pid::from_raw(process.parse().ok().filter(|id| *id > 0)?)
}

/// Returns whether a process no longer exists. Another process can have the same ID since then. Its
/// end permits the removal.
fn has_ended(process: Pid) -> bool {
    test_kill_process(process) == Err(Errno::SRCH)
}

/// Returns the configuration in JSON, which is a subset of the YAML that gvproxy reads.
fn configuration(ports: &[PublishedPort]) -> Value {
    let forwards = ports.iter().map(|port| {
        let protocol = match port.protocol {
            PortProtocol::Tcp => "",
            PortProtocol::Udp => "udp:",
        };
        let host = format!("{protocol}{}:{}", port.address, port.host);
        let guest = format!("{}:{}", NetworkSpec::GUEST_ADDRESS, port.guest);
        (host, Value::from(guest))
    });
    json!({
        "log-level": "error",
        "stack": {
            "mtu": FrameStream::MTU,
            "subnet": SUBNET,
            "gatewayIP": NetworkSpec::GATEWAY,
            "deviceIP": NetworkSpec::GUEST_ADDRESS,
            "hostIP": HOST_ADDRESS,
            // Without a table, the address of the host leads to its loopback interface. macOS also
            // treats the unspecified address as the loopback interface.
            "nat": { HOST_ADDRESS: NOWHERE, "0.0.0.0": NOWHERE },
            "forwards": forwards.collect::<Map<_, _>>(),
        },
    })
}

/// Creates a file that only this user can read.
fn write_file(path: &Path, content: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(content.as_bytes())
}

/// Returns 32 random hexadecimal digits.
fn random_text() -> io::Result<String> {
    let bytes = kiln_random::random_bytes::<16>()?;
    Ok(bytes.iter().fold(String::new(), |mut text, byte| {
        // Writing to a string cannot fail.
        let _ = write!(text, "{byte:02x}");
        text
    }))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn ports_are_forwarded_to_the_guest() {
        let ports = ["8080:80", "udp:0.0.0.0:5353:53"].map(|text| text.parse().unwrap());
        let expected = json!({
            "127.0.0.1:8080": "198.18.0.2:80",
            "udp:0.0.0.0:5353": "198.18.0.2:53",
        });
        assert_eq!(configuration(&ports)["stack"]["forwards"], expected);
    }

    #[test]
    fn no_address_of_the_guest_leads_to_the_loopback_interface() {
        let stack = &configuration(&[])["stack"];
        let host = stack["hostIP"].as_str().unwrap();
        for address in [host, "0.0.0.0"] {
            assert_eq!(stack["nat"][address], "0.0.0.1");
        }
        assert_eq!(stack["nat"].as_object().unwrap().len(), 2);
    }

    #[test]
    fn directories_of_ended_processes_are_removed() {
        let mut ended = process::Command::new("/usr/bin/true").spawn().unwrap();
        ended.wait().unwrap();
        let random = random_text().unwrap();
        let directory = |owner: &str| {
            let directory = env::temp_dir().join(format!("{owner}-{random}"));
            fs::create_dir(&directory).unwrap();
            fs::write(directory.join("token"), "").unwrap();
            directory
        };
        let abandoned = directory(&format!("{PREFIX}{}", ended.id()));
        let others = [
            format!("{PREFIX}{}", process::id()),
            format!("{PREFIX}0"),
            format!("{PREFIX}-1"),
            format!("other-{}", ended.id()),
        ];
        let others = others.map(|owner| directory(&owner));
        drop(Settings::new(&[]).unwrap());
        assert!(!abandoned.exists());
        for other in others {
            assert!(other.exists(), "{}", other.display());
            fs::remove_dir_all(other).unwrap();
        }
    }

    #[test]
    fn only_this_user_can_read_the_files_until_the_start() {
        let settings = Settings::new(&[]).unwrap();
        let directory = settings.directory().to_owned();
        for (path, expected) in [
            (directory.clone(), 0o700),
            (settings.configuration(), 0o600),
            (settings.token(), 0o600),
        ] {
            let mode = fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, expected);
        }
        let token = fs::read_to_string(settings.token()).unwrap();
        assert_eq!(token.len(), 32);
        let other = Settings::new(&[]).unwrap();
        assert_ne!(token, fs::read_to_string(other.token()).unwrap());
        drop(settings);
        assert!(!directory.exists());
    }
}
