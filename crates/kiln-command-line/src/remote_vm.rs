//! VMs on other hosts, exposed by `kiln expose`.
//!
//! A command refers to such a VM by its URL, such as `https://10.0.0.2:7443`. Each URL belongs to
//! one VM, because each VM has a separate process.

use std::env;
use std::path::PathBuf;
use std::time::Duration;

use kiln_error_codes::ErrorCode;
use kiln_sdk::{Client, ClientCredentials, RemoteError};

use crate::command_trace;
use crate::failure::Failure;
use crate::vm_client::VmClient;

/// The scheme of a URL. A VM name cannot contain a slash, so the two are unambiguous.
const SCHEME: &str = "https://";

/// The environment variable for the directory with the credentials.
const CREDENTIALS_VARIABLE: &str = "KILN_CREDENTIALS";

/// The time limit for the first request.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Returns the address and the port in the URL of a VM, or `None` for the name of a VM.
pub(crate) fn address_in(vm: &str) -> Option<&str> {
    let address = vm.strip_prefix(SCHEME)?;
    Some(address.strip_suffix('/').unwrap_or(address))
}

/// Splits a location such as `https://10.0.0.2:7443:/srv` into the URL of a VM and a path in its
/// guest.
pub(crate) fn split_path(location: &str) -> Option<(&str, &str)> {
    let path_start = location.strip_prefix(SCHEME)?.find('/')?;
    let (url, path) = location.split_at_checked(SCHEME.len() + path_start)?;
    Some((url.strip_suffix(':')?, path))
}

/// Returns a client of the VM at a URL with this address.
pub(crate) fn connect(url: &str, address: &str) -> Result<VmClient, Failure> {
    let client = client_at(url, address)?;
    let mut vms = client.clone().with_timeout(TIMEOUT).vms()?;
    let vm = vms.pop().ok_or_else(|| Failure {
        code: ErrorCode::VmNotFound,
        detail: format!("the process at `{url}` has no VM yet"),
        fix: None,
    })?;
    Ok(VmClient::new(client, vm.name, url.to_owned()))
}

/// Returns a client of the process at a URL with this address, which may have no VM yet.
pub(crate) fn client_at(url: &str, address: &str) -> Result<Client, Failure> {
    let directory = credentials_directory()?;
    let credentials = ClientCredentials {
        certificate: directory.join("client.pem"),
        key: directory.join("client.key"),
        host_authority: directory.join("authority.pem"),
    };
    let client = Client::remote(address, &credentials);
    client
        .map(command_trace::continued_by)
        .map_err(|error| match error {
            RemoteError::InvalidAddress(_) => Failure {
                code: ErrorCode::InvalidValue,
                detail: format!("`{url}` is not a valid URL of a VM"),
                fix: Some(
                    "specify the address and the port, such as `https://10.0.0.2:7443`".to_owned(),
                ),
            },
            error => Failure {
                code: ErrorCode::CertificateNotUsable,
                detail: error.to_string(),
                fix: Some(format!(
                    "put `client.pem`, `client.key` and `authority.pem` into {}, or set \
                 `{CREDENTIALS_VARIABLE}` to their directory",
                    directory.display()
                )),
            },
        })
}

/// Returns the failure of a command that works only on the host of the VM.
#[cfg(target_os = "linux")]
pub(crate) fn not_possible(url: &str) -> Failure {
    Failure {
        code: ErrorCode::NotPossibleRemotely,
        detail: format!("this command cannot be used with the remote VM `{url}`"),
        fix: Some("run the command on the host of the VM, for example over SSH".to_owned()),
    }
}

/// Returns the directory with the credentials of the current user.
fn credentials_directory() -> Result<PathBuf, Failure> {
    let variable = |name| env::var_os(name).filter(|value| !value.is_empty());
    if let Some(directory) = variable(CREDENTIALS_VARIABLE) {
        return Ok(directory.into());
    }
    let configuration = variable("XDG_CONFIG_HOME").map(PathBuf::from);
    let configuration = configuration
        .or_else(|| variable("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or_else(|| Failure {
            code: ErrorCode::CertificateNotUsable,
            detail: "cannot determine the directory of the credentials, because `HOME` is not set"
                .to_owned(),
            fix: Some(format!("set `{CREDENTIALS_VARIABLE}` to a directory")),
        })?;
    Ok(configuration.join("kiln/credentials"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_url_contains_an_address() {
        assert_eq!(address_in("https://10.0.0.2:7443"), Some("10.0.0.2:7443"));
        assert_eq!(address_in("https://[::1]:7443/"), Some("[::1]:7443"));
        for name in ["web", "https", "http://10.0.0.2:7443", "10.0.0.2:7443"] {
            assert_eq!(address_in(name), None, "{name}");
        }
    }
}
