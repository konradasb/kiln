//! `kiln cp`: copies files between the host and a guest.

use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_units::ByteSize;

use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::{host_vm, remote_vm};

/// The arguments of `kiln cp`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln cp site web:/srv                        # creates /srv/site if /srv exists
  kiln cp web:/var/log/messages .
  kiln cp --max-size=100MiB web:/srv/out .     # an error if the guest sends more
  kiln cp ./a:b web:/tmp                       # a file name with a colon
  kiln cp site fra1/web:/srv                   # to a VM of a host in `kiln host ls`
  kiln cp site https://10.0.0.2:7443:/srv      # to a remote VM, exposed by `kiln expose`

The path without a VM is on this computer, also if the VM is on another host.

Directories are copied recursively, and symbolic links as links. Existing files are replaced. The
copies belong to the current user on the host, and to root in the guest.

The guest must run `kiln-agent`, and the VM needs a vsock device (`--vsock cid=3`). A malicious
guest cannot write outside the destination, but without `--max-size` it can fill the filesystem.")]
pub(crate) struct CopyFiles {
    /// Time to wait for the guest agent, in seconds.
    #[arg(long, value_name = "SECONDS", default_value_t = 10)]
    wait: u32,
    /// Maximum size of a copy from a guest, with 4 KiB for each entry in a directory.
    #[arg(long, value_name = "SIZE")]
    max_size: Option<ByteSize>,
    /// Source file or directory: a host path, or VM:PATH in a guest.
    #[arg(value_name = "FROM", value_parser = parse_place)]
    from: Place,
    /// Destination: a host path, or VM:PATH in a guest. The copy goes into an existing directory.
    #[arg(value_name = "TO", value_parser = parse_place)]
    to: Place,
}

/// The location of a file.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Place {
    /// A path on the host.
    Host(PathBuf),
    /// A path in a guest.
    Guest {
        /// The name or the URL of the VM.
        name: String,
        /// The path in the guest.
        path: String,
    },
}

/// Parses a location: `web:/srv` is in a guest, and an argument without a colon before the first
/// `/` is on the host. The URL of a remote VM can also precede the path in the guest. For a VM on a
/// host, see [`Place::resolved`].
fn parse_place(text: &str) -> Result<Place, String> {
    if remote_vm::is_url(text) {
        let place = remote_vm::split_path(text);
        let (url, path) =
            place.ok_or("expected a path in the guest, such as `https://10.0.0.2:7443:/srv`")?;
        let (name, path) = (url.to_owned(), path.to_owned());
        return Ok(Place::Guest { name, path });
    }
    let guest = text.split_once(':').filter(|(name, _)| !name.contains('/'));
    let Some((name, path)) = guest else {
        return Ok(Place::Host(text.into()));
    };
    if name.is_empty() {
        return Err("a VM name is required before the colon".to_owned());
    }
    if !path.starts_with('/') {
        return Err("a path in a guest must begin with `/`".to_owned());
    }
    let (name, path) = (name.to_owned(), path.to_owned());
    Ok(Place::Guest { name, path })
}

impl Place {
    /// Returns the location in a guest for a path such as `fra1/web:/srv`, if the user has added the
    /// host `fra1`. Otherwise, the text remains a path, because file names can contain colons.
    fn resolved(&self) -> Result<Self, Failure> {
        let Self::Host(path) = self else {
            return Ok(self.clone());
        };
        let parts = path.to_str().and_then(|text| text.split_once(":/"));
        let Some((name, path)) = parts else {
            return Ok(self.clone());
        };
        Ok(match host_vm::split_known(name)? {
            Some(_) => Self::Guest {
                name: name.to_owned(),
                path: format!("/{path}"),
            },
            None => self.clone(),
        })
    }
}

impl CopyFiles {
    /// Copies the files.
    pub(crate) fn run(&self) -> Result<(), Failure> {
        let agent = |name| {
            let wait = Duration::from_secs(self.wait.into());
            NamedVm::find(name)?.agent(wait)
        };
        match (&self.from.resolved()?, &self.to.resolved()?) {
            (Place::Host(from), Place::Guest { name, path }) => {
                if self.max_size.is_some() {
                    return Err(Failure {
                        code: ErrorCode::InvalidValue,
                        detail: "`--max-size` applies only to a copy from a guest".to_owned(),
                        fix: Some("remove `--max-size`".to_owned()),
                    });
                }
                Ok(agent(name)?.copy_in(from, path)?)
            }
            (Place::Guest { name, path }, Place::Host(to)) => {
                let mut agent = agent(name)?;
                if let Some(max_size) = self.max_size {
                    agent = agent.with_max_copy_size(max_size);
                }
                Ok(agent.copy_out(path, to)?)
            }
            _ => Err(Failure {
                code: ErrorCode::InvalidValue,
                detail: "exactly one of the two locations must be in a guest".to_owned(),
                fix: Some(
                    "write the location in the guest as `web:/path`, or as `fra1/web:/path` for a \
                     host of `kiln host ls`"
                        .to_owned(),
                ),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colon_separates_the_vm_and_the_path() {
        let guest = Place::Guest {
            name: "web".to_owned(),
            path: "/a:b".to_owned(),
        };
        assert_eq!(parse_place("web:/a:b"), Ok(guest));
        for name in [
            "https://10.0.0.2:7443",
            "https://[::1]:7443",
            "https://gateway.example/team/v1/vms/web",
        ] {
            let guest = Place::Guest {
                name: name.to_owned(),
                path: "/a:/b".to_owned(),
            };
            assert_eq!(parse_place(&format!("{name}:/a:/b")), Ok(guest));
        }
        for here in ["a", "./a:b", "/a:/b", "."] {
            assert_eq!(parse_place(here), Ok(Place::Host(here.into())));
        }
        for wrong in [
            "web:",
            "web:a",
            ":/a",
            "https://10.0.0.2:7443",
            "https://10.0.0.2:7443/a",
        ] {
            parse_place(wrong).unwrap_err();
        }
    }
}
