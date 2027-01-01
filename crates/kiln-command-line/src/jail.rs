//! `kiln jail`: serves the API for one VM in a jail.

use std::convert::Infallible;
use std::env;
use std::ffi::{CString, NulError, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_jailer::{
    ControlGroup, ControlGroupLimit, Jail as Walls, JailError, JailNetwork, JailUser, ProcessLimits,
};
use kiln_units::{ByteSize, PciAddress};

use crate::diagnostics;
use crate::failure::Failure;
use crate::serve::launch_id;

/// The arguments of `kiln jail`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  mkdir -p /srv/web && cp vmlinux rootfs.ext4 /srv/web
  chown 1000:1000 /srv/web/rootfs.ext4
  kiln jail --root /srv/web --user 1000 &
  curl --unix-socket /srv/web/run/api.sock http://kiln/v1/vms --data-binary \\
    '{\"spec\": {\"boot\": {\"kernel\": \"/vmlinux\"}, \"disks\": [{\"path\": \"/rootfs.ext4\"}]}}'

The jailed process keeps its process ID. Paths in the API are paths in the jail. Kiln creates the
device nodes that a VM needs, such as /dev/kvm. It does not remove the root directory or the control
group after the VM has ended.

Use a separate user for each VM: processes of the same user can access each other.")]
pub(crate) struct Jail {
    /// Root directory of the jail. It must contain the files that the VM needs, such as the kernel
    /// and the disks.
    #[arg(long, value_name = "DIRECTORY")]
    root: PathBuf,
    /// Numeric user and group ID of the process. The group ID defaults to the user ID.
    #[arg(long, value_name = "UID[:GID]")]
    user: Numbers,
    /// Path of the API socket in the jail. Kiln creates its directory if necessary.
    #[arg(long, value_name = "PATH", default_value = "/run/api.sock", value_parser = absolute_path)]
    socket: PathBuf,
    /// ID that the API reports, so that the caller recognises this process, as with `kiln serve`.
    #[arg(long, value_name = "ID", value_parser = launch_id)]
    launch_id: Option<String>,
    /// Network namespace to join, such as /run/netns/web, for a VM with network cards. By default,
    /// the process has an empty network namespace.
    #[arg(long, value_name = "FILE")]
    network_namespace: Option<PathBuf>,
    /// Control group (version 2) to join, such as kiln/web. Kiln creates it if necessary.
    #[arg(long, value_name = "PATH")]
    cgroup: Option<PathBuf>,
    /// Limit of the control group, such as memory.max=1G. Can be repeated.
    #[arg(long, value_name = "FILE=VALUE", requires = "cgroup")]
    cgroup_limit: Vec<ControlGroupLimit>,
    /// PCI address of a device of the host that the VM can use, such as 01:00.0. The spec of the VM
    /// must also name it in `host_devices`. Can be repeated.
    #[arg(long, value_name = "ADDRESS")]
    host_device: Vec<PciAddress>,
    /// Maximum number of open files of the process.
    #[arg(long, value_name = "COUNT", default_value_t = 2048)]
    open_files: u64,
    /// Maximum size of each file that the process writes, such as 10GiB. Writes beyond it fail,
    /// and the VM keeps running.
    #[arg(long, value_name = "SIZE")]
    file_size: Option<ByteSize>,
}

/// The numeric IDs of a user and a group, neither of which is root.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Numbers(JailUser);

impl FromStr for Numbers {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (user, group) = text.split_once(':').unwrap_or((text, text));
        let number = |text: &str| match text.parse() {
            // The kernel reserves the largest number for "no change".
            Ok(0 | u32::MAX) => Err("the user and the group of a jail must not be root"),
            Ok(number) => Ok(number),
            Err(_) => Err("expected numeric IDs, such as 1000 or 1000:1000"),
        };
        Ok(Self(JailUser {
            user_id: number(user)?,
            group_id: number(group)?,
        }))
    }
}

/// Parses an absolute path, which does not depend on the working directory.
fn absolute_path(text: &str) -> Result<PathBuf, &'static str> {
    let path = PathBuf::from(text);
    if path.is_absolute() && path.file_name().is_some() {
        Ok(path)
    } else {
        Err("expected an absolute path in the jail")
    }
}

impl Jail {
    /// Jails this process and executes `kiln serve`. Returns only on failure.
    pub(crate) fn run(self) -> Result<Infallible, Failure> {
        let control_group = self
            .cgroup
            .map(|path| ControlGroup::new(&path, self.cgroup_limit))
            .transpose()
            .map_err(|error| Failure {
                code: ErrorCode::JailControlGroupNotUsable,
                detail: error.to_string(),
                fix: None,
            })?;
        let walls = Walls {
            root: self.root,
            // An absolute path of a file has a parent.
            writable_directory: self.socket.parent().unwrap_or(Path::new("/")).to_owned(),
            user: self.user.0,
            network: self
                .network_namespace
                .map_or(JailNetwork::Empty, JailNetwork::Namespace),
            control_group,
            limits: ProcessLimits {
                open_files: self.open_files,
                file_size: self.file_size,
            },
            pci_devices: self.host_device,
        };
        let level = log::max_level().as_str().to_lowercase();
        let format = diagnostics::format().as_str();
        let options = ["--log", &level, "--log-format", format];
        let arguments = ["kiln"].into_iter().chain(options);
        let arguments = arguments.chain(["serve", "--socket"]).map(OsStr::new);
        let launch_id = self.launch_id.map(|id| format!("--launch-id={id}"));
        let arguments: Result<Vec<CString>, NulError> = arguments
            .chain([self.socket.as_os_str()])
            .chain(launch_id.iter().map(OsStr::new))
            .map(|argument| CString::new(argument.as_bytes()))
            .collect();
        // Command-line arguments contain no null bytes.
        let arguments = arguments.unwrap_or_default();
        walls
            .execute(&arguments, &trace_variables())
            .map_err(Failure::from)
    }
}

/// Returns the environment variables that configure the export of traces, for the jailed process.
/// Their paths and addresses refer to the jail.
fn trace_variables() -> Vec<CString> {
    let variables = kiln_trace_exporter::VARIABLES.into_iter();
    let variables = variables.filter_map(|name| {
        let value = env::var_os(name)?;
        let variable = [name.as_bytes(), b"=", value.as_bytes()].concat();
        // The value of an environment variable contains no null bytes.
        CString::new(variable).ok()
    });
    variables.collect()
}

impl From<JailError> for Failure {
    fn from(error: JailError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_has_one_or_two_ids_and_is_never_root() {
        let numbers = |user_id, group_id| Ok(Numbers(JailUser { user_id, group_id }));
        assert_eq!("1000".parse(), numbers(1000, 1000));
        assert_eq!("1000:36".parse(), numbers(1000, 36));
        for text in [
            "",
            "0",
            "1000:0",
            "0:1000",
            "4294967295",
            "web",
            "1:",
            ":1",
            "1:2:3",
        ] {
            assert!(text.parse::<Numbers>().is_err(), "{text}");
        }
    }

    #[test]
    fn the_path_of_the_socket_is_absolute() {
        assert!(absolute_path("/run/api.sock").is_ok());
        for text in ["", "api.sock", "/", "../api.sock", "/run/.."] {
            assert!(absolute_path(text).is_err(), "{text}");
        }
    }
}
