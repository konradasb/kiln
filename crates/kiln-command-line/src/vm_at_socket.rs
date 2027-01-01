//! VMs of this host outside the runtime directory, such as those of `kiln jail`.
//!
//! A command refers to such a VM by the path of its API socket. Kiln has no record of the VM, so
//! only commands that need nothing but the API can use it.

use std::path::PathBuf;

use kiln_error_codes::ErrorCode;
use kiln_sdk::Client;
use kiln_spec::check_name;

use crate::command_trace;
use crate::failure::Failure;
use crate::remote_vm;
use crate::vm_client::VmClient;

/// Returns whether this is the path of a socket, and not the name or the URL of a VM. A name cannot
/// contain a slash.
pub(crate) fn is_path(vm: &str) -> bool {
    vm.contains('/') && !vm.contains("://")
}

/// Returns a client of the process at a socket, which may have no VM yet.
pub(crate) fn client_at(path: &str) -> Client {
    command_trace::continued_by(Client::new(PathBuf::from(path)))
}

/// Returns a client of the VM at a socket.
pub(crate) fn connect(path: &str) -> Result<VmClient, Failure> {
    let client = client_at(path);
    let process = VmClient::new(client.clone(), String::new(), path.to_owned());
    let vms = process.quick().vms();
    let vms = vms.map_err(|error| process.failure(error))?;
    let name = remote_vm::the_only(vms, path)?.name;
    // The process may be compromised, and its metrics contain the name.
    check_name(&name)?;
    Ok(VmClient::new(client, name, path.to_owned()))
}

/// Fails if `vm` is the path of a socket, for a command that needs the directory of the VM. `fix`
/// is the alternative.
pub(crate) fn refuse(vm: &str, fix: &str) -> Result<(), Failure> {
    if !is_path(vm) {
        return Ok(());
    }
    Err(Failure {
        code: ErrorCode::InvalidValue,
        detail: format!("this command requires a background VM, and not the socket `{vm}`"),
        fix: Some(fix.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_path_contains_a_slash() {
        for path in ["/run/web.sock", "./web.sock", "run/web.sock"] {
            assert!(is_path(path), "{path}");
            assert!(refuse(path, "").is_err(), "{path}");
        }
        for vm in ["web", "web.sock", "https://10.0.0.2:7443", "http://host/a"] {
            assert!(!is_path(vm), "{vm}");
            assert!(refuse(vm, "").is_ok(), "{vm}");
        }
    }

    #[test]
    fn a_path_without_a_process_is_no_ended_process() {
        let failure = connect("./no-such.sock").unwrap_err();
        assert_eq!(failure.code, ErrorCode::ProcessGone);
        let expected = "no process listens on the socket `./no-such.sock`";
        assert_eq!(failure.detail, expected);
    }
}
