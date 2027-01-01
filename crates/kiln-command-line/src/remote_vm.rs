//! VMs on other hosts, behind `kiln expose` or a gateway.
//!
//! A command refers to such a VM by its URL. `https://10.0.0.2:7443` is the address of a `kiln
//! expose`, which serves one VM. Behind a gateway, the URL is that of the VM in the API, such as
//! `https://gateway.example/team/v1/vms/web`. If the gateway has a separate path for each VM
//! process, the URL can end before `/v1`.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, io};

use kiln_api::Vm;
use kiln_error_codes::ErrorCode;
use kiln_sdk::{Client, ClientCredentials, RemoteError, TokenCredentials};

use crate::command_trace;
use crate::failure::Failure;
use crate::vm_client::VmClient;

/// The scheme of a URL. A VM name cannot contain a slash, so the two are unambiguous.
const SCHEME: &str = "https://";

/// The path of the VMs in the API.
const VMS_PATH: &str = "/v1/vms/";

/// The environment variable for the directory with the credentials.
const CREDENTIALS_VARIABLE: &str = "KILN_CREDENTIALS";

/// The time limit for the first request.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Returns whether this is the URL of a VM, and not its name.
pub(crate) fn is_url(vm: &str) -> bool {
    vm.starts_with(SCHEME)
}

/// Splits a location such as `https://10.0.0.2:7443:/srv` into the URL of a VM and a path in its
/// guest.
pub(crate) fn split_path(location: &str) -> Option<(&str, &str)> {
    // The URL itself contains no such separator after the scheme.
    let url_length = location.strip_prefix(SCHEME)?.find(":/")?;
    let (url, path) = location.split_at_checked(SCHEME.len() + url_length)?;
    Some((url, path.strip_prefix(':')?))
}

/// Splits the URL of a VM into the URL of the API and the name of the VM, if it contains one.
fn split_name(url: &str) -> (&str, Option<&str>) {
    // A slash of the scheme is not the end of a path.
    let shorter = url.strip_suffix('/').filter(|url| is_url(url));
    let url = shorter.unwrap_or(url);
    match url.rsplit_once(VMS_PATH) {
        Some((api, name)) if !name.is_empty() && !name.contains('/') => (api, Some(name)),
        _ => (url, None),
    }
}

/// Returns a client of the VM at a URL.
pub(crate) fn connect(url: &str) -> Result<VmClient, Failure> {
    let (api, name) = split_name(url);
    let client = client_of(api)?;
    if let Some(name) = name {
        return Ok(VmClient::new(client, name.to_owned(), url.to_owned()));
    }
    let vms = client.clone().with_timeout(TIMEOUT).vms()?;
    let vm = the_only(vms, api)?;
    Ok(VmClient::new(client, vm.name, url.to_owned()))
}

/// Returns the only VM of the API at a URL. A command must not choose one of several.
pub(crate) fn the_only(mut vms: Vec<Vm>, api: &str) -> Result<Vm, Failure> {
    if vms.len() > 1 {
        return Err(Failure {
            code: ErrorCode::InvalidValue,
            detail: format!("there are {} VMs at `{api}`", vms.len()),
            fix: Some(format!("specify one of them, as in `{api}{VMS_PATH}NAME`")),
        });
    }
    vms.pop().ok_or_else(|| Failure {
        code: ErrorCode::VmNotFound,
        detail: format!("the process at `{api}` has no VM yet"),
        fix: Some("migrate or create the VM, or end the process".to_owned()),
    })
}

/// Returns a client of the process at a URL, which may have no VM yet.
pub(crate) fn client_at(url: &str) -> Result<Client, Failure> {
    match split_name(url) {
        (api, None) => client_of(api),
        (api, Some(_)) => Err(Failure {
            code: ErrorCode::InvalidValue,
            detail: format!("`{url}` is a VM, not a process that waits for one"),
            fix: Some(format!("specify the URL of the process, such as `{api}`")),
        }),
    }
}

/// Returns a client of the API at a URL, with the credentials of the current user for its host.
fn client_of(url: &str) -> Result<Client, Failure> {
    let directory = credentials_directory()?;
    let token = token_credentials(&directory.join(directory_name(url)))?;
    let client = if let Some(credentials) = token {
        Client::remote_with_token(url, &credentials)
    } else {
        let credentials = ClientCredentials {
            certificate: directory.join("client.pem"),
            key: directory.join("client.key"),
            host_authority: directory.join("authority.pem"),
        };
        Client::remote(url, &credentials)
    };
    client
        .map(command_trace::continued_by)
        .map_err(|error| not_usable(&error, &directory, url))
}

/// Returns the name of the directory with the token for the host in a URL: the host in lower case,
/// and the port unless it is the default one. A token is therefore never sent to another host.
fn directory_name(url: &str) -> String {
    let host = url.strip_prefix(SCHEME).unwrap_or(url);
    let host = host.split('/').next().unwrap_or_default();
    host.strip_suffix(":443")
        .unwrap_or(host)
        .to_ascii_lowercase()
}

/// Reads the credentials for a gateway. Returns nothing if its directory has no token.
fn token_credentials(directory: &Path) -> Result<Option<TokenCredentials>, Failure> {
    let path = directory.join("token");
    let token = match fs::read_to_string(&path) {
        Ok(token) => token,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(token_not_read(&path, &error)),
    };
    let authority = directory.join("authority.pem");
    Ok(Some(TokenCredentials {
        token,
        host_authority: authority.exists().then_some(authority),
    }))
}

/// Returns the failure for a token that cannot be read.
fn token_not_read(path: &Path, error: &io::Error) -> Failure {
    Failure {
        code: ErrorCode::CertificateNotUsable,
        detail: format!(
            "cannot read the access token in {}: {error}",
            path.display()
        ),
        fix: None,
    }
}

/// Returns the failure for an address or credentials that the SDK does not accept.
fn not_usable(error: &RemoteError, directory: &Path, url: &str) -> Failure {
    match error {
        RemoteError::InvalidAddress(_) => Failure {
            code: ErrorCode::InvalidValue,
            detail: format!("`{url}` is not a valid URL of a VM"),
            fix: Some(
                "specify the address and the port, such as `https://10.0.0.2:7443`, or a VM \
                 behind a gateway, such as `https://gateway.example/v1/vms/web`"
                    .to_owned(),
            ),
        },
        RemoteError::UnexpectedPart => Failure {
            code: ErrorCode::InvalidValue,
            detail: error.to_string(),
            fix: None,
        },
        error => Failure {
            code: ErrorCode::CertificateNotUsable,
            detail: error.to_string(),
            fix: Some(format!(
                "put `client.pem`, `client.key` and `authority.pem` into {directory}, or an access \
                 token into {directory}/{}/token, or set `{CREDENTIALS_VARIABLE}` to another \
                 directory",
                directory_name(url),
                directory = directory.display(),
            )),
        },
    }
}

/// Returns the failure of a command that works only on the host of the VM.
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
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_url_has_a_scheme() {
        assert!(is_url("https://10.0.0.2:7443"));
        for name in ["web", "https", "http://10.0.0.2:7443", "10.0.0.2:7443"] {
            assert!(!is_url(name), "{name}");
        }
    }

    #[test]
    fn the_url_of_a_vm_can_end_with_its_name() {
        for (url, expected) in [
            ("https://a:7443", ("https://a:7443", None)),
            ("https://[::1]:7443/", ("https://[::1]:7443", None)),
            ("https://a/v1/vms/web", ("https://a", Some("web"))),
            ("https://a/b/v1/vms/web/", ("https://a/b", Some("web"))),
            ("https://a/v1/b/vms/web", ("https://a/v1/b/vms/web", None)),
            ("https://a/v1/vms/web/b", ("https://a/v1/vms/web/b", None)),
            ("https://a/v1/vms/", ("https://a/v1/vms", None)),
            ("https://", ("https://", None)),
        ] {
            assert_eq!(split_name(url), expected, "{url}");
        }
    }

    #[test]
    fn a_url_without_a_name_needs_a_single_vm() {
        let vms = |count: usize| {
            let vm = json!({
                "name": "web",
                "state": "running",
                "process": { "id": 1 },
                "spec": { "boot": { "kernel": "/vmlinux" } },
            });
            vec![serde_json::from_value::<Vm>(vm).unwrap(); count]
        };
        assert_eq!(the_only(vms(1), "https://a").unwrap().name, "web");
        let none = the_only(vms(0), "https://a").unwrap_err();
        assert_eq!(none.code, ErrorCode::VmNotFound);
        let several = the_only(vms(2), "https://a").unwrap_err();
        assert_eq!(several.code, ErrorCode::InvalidValue);
        let fix = several.fix.unwrap();
        assert!(fix.contains("https://a/v1/vms/NAME"), "{fix}");
    }

    #[test]
    fn each_host_has_a_directory_for_its_token() {
        for (url, name) in [
            ("https://Gateway.example/team", "gateway.example"),
            ("https://gateway.example:443", "gateway.example"),
            ("https://gateway.example:8443/a", "gateway.example:8443"),
            ("https://[::1]:7443", "[::1]:7443"),
        ] {
            assert_eq!(directory_name(url), name);
        }
    }
}
