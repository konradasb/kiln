//! `kiln cp`: copies files between the host and a guest.

use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_units::ByteSize;

use crate::failure::Failure;
use crate::named_vm::NamedVm;
use crate::remote_vm;
use crate::vm_at_socket;

/// The arguments of `kiln cp`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln cp site web:/srv                        # creates /srv/site if /srv exists
  kiln cp web:/var/log/messages .
  kiln cp --max-size=100MiB web:/srv/out .     # an error if the guest sends more
  kiln cp ./a:b web:/tmp                       # a file name with a colon
  kiln cp site https://10.0.0.2:7443:/srv      # to a remote VM, exposed by `kiln expose`
  kiln cp site /srv/web/run/api.sock:/srv      # to a VM of `kiln jail`

Directories are copied recursively, and symbolic links as links. Existing files are replaced. The
copies belong to the current user on the host, and to root in the guest. A path in a guest can lead
through a symbolic link of a user other than root only to a directory of this user.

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
/// `/` is on the host. The URL of a remote VM and the path of an API socket can also precede the
/// path in the guest.
fn parse_place(text: &str) -> Result<Place, String> {
    if remote_vm::is_url(text) {
        let place = remote_vm::split_path(text);
        let (url, path) =
            place.ok_or("expected a path in the guest, such as `https://10.0.0.2:7443:/srv`")?;
        let (name, path) = (url.to_owned(), path.to_owned());
        return Ok(Place::Guest { name, path });
    }
    if let Some((socket, path)) = split_socket(text) {
        let (name, path) = (socket.to_owned(), path.to_owned());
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

/// Splits a location such as `/run/web.sock:/srv` into the path of a socket and a path in the
/// guest. A path on the host can also contain a colon, so the first part must be an existing
/// socket.
fn split_socket(location: &str) -> Option<(&str, &str)> {
    let separators = location.match_indices(":/").map(|(position, _)| position);
    let mut parts = separators.filter_map(|position| location.split_at_checked(position));
    let (socket, path) = parts.find(|(socket, _)| {
        let status = fs::metadata(socket);
        vm_at_socket::is_path(socket) && status.is_ok_and(|status| status.file_type().is_socket())
    })?;
    Some((socket, path.strip_prefix(':')?))
}

impl CopyFiles {
    /// Copies the files.
    pub(crate) fn run(&self) -> Result<(), Failure> {
        let agent = |name| {
            let wait = Duration::from_secs(self.wait.into());
            NamedVm::find(name)?.agent(wait)
        };
        match (&self.from, &self.to) {
            (Place::Host(from), Place::Guest { name, path }) => {
                check_that_it_has_a_name(from)?;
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
                check_that_it_has_a_name(Path::new(path))?;
                let mut agent = agent(name)?;
                if let Some(max_size) = self.max_size {
                    agent = agent.with_max_copy_size(max_size);
                }
                Ok(agent.copy_out(path, to)?)
            }
            (Place::Host(from), Place::Host(to))
                if let Some(socket) = missing_socket(from).or_else(|| missing_socket(to)) =>
            {
                Err(Failure {
                    code: ErrorCode::ProcessGone,
                    detail: format!("there is no API socket at `{}`", socket.display()),
                    fix: Some("check the path of the socket, and that its VM runs".to_owned()),
                })
            }
            _ => Err(Failure {
                code: ErrorCode::InvalidValue,
                detail: "exactly one of the two locations must be in a guest".to_owned(),
                fix: Some("write the location in the guest as `web:/path`".to_owned()),
            }),
        }
    }
}

/// Returns the path before `:/` in a path on the host that does not exist. The user has probably
/// meant an API socket and a path in the guest.
fn missing_socket(path: &Path) -> Option<&Path> {
    if path.exists() {
        return None;
    }
    let (socket, _) = path.to_str()?.split_once(":/")?;
    vm_at_socket::is_path(socket).then(|| Path::new(socket))
}

/// Checks that the path of a source ends with a name, which the copy in an existing directory
/// receives.
fn check_that_it_has_a_name(source: &Path) -> Result<(), Failure> {
    if source.file_name().is_some() {
        return Ok(());
    }
    Err(Failure {
        code: ErrorCode::InvalidValue,
        detail: format!(
            "the source `{}` does not end with the name of a file or directory",
            source.display()
        ),
        fix: Some("specify a path with a name, such as `../site` instead of `.`".to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_without_a_name_is_refused_before_the_connection() {
        for (from, to) in [(".", "web:/srv"), ("site/..", "web:/srv"), ("web:/", ".")] {
            let copy = CopyFiles {
                wait: 0,
                max_size: None,
                from: parse_place(from).unwrap(),
                to: parse_place(to).unwrap(),
            };
            let failure = copy.run().unwrap_err();
            assert_eq!(failure.code, ErrorCode::InvalidValue, "{failure}");
            assert!(failure.detail.contains("does not end with the name"));
        }
        check_that_it_has_a_name(Path::new("site/")).unwrap();
    }

    #[test]
    fn an_absent_api_socket_is_named() {
        let run = |from, to| {
            let copy = CopyFiles {
                wait: 0,
                max_size: None,
                from: parse_place(from).unwrap(),
                to: parse_place(to).unwrap(),
            };
            copy.run().unwrap_err()
        };
        for (from, to) in [
            ("site", "/absent/api.sock:/srv"),
            ("/absent/api.sock:/srv", "."),
        ] {
            let failure = run(from, to);
            assert_eq!(failure.code, ErrorCode::ProcessGone, "{failure}");
            assert!(failure.detail.contains("`/absent/api.sock`"), "{failure}");
        }
        for (from, to) in [("site", "/srv"), ("site", "./a:b"), ("web:/a", "web:/b")] {
            let failure = run(from, to);
            assert!(failure.detail.contains("exactly one"), "{failure}");
        }
    }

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
