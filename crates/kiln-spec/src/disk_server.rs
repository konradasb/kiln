//! Disk servers, which fetch the image of a disk on demand.

use std::num::NonZeroU32;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{DiskSpec, HostUse, PassedPath, SpecError};

/// The default timeout of a read.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// The maximum length of the name of an image, in bytes. The name is part of a message.
pub(crate) const MAX_IMAGE_NAME: usize = 4096;

/// An image that a disk server fetches on demand.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiskServerSpec {
    /// The name of the image. Only the server interprets it.
    #[schemars(length(min = 1, max = 4096))]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_IMAGE]))]
    pub image: String,
    /// How long a read of the guest waits for the server, in milliseconds. The same limit applies
    /// to the first connection to the server. The default is 60000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<NonZeroU32>,
    /// The action if a read exceeds the timeout.
    #[serde(default)]
    pub on_timeout: OnDiskTimeout,
}

/// The action if a read exceeds the timeout of a disk server.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OnDiskTimeout {
    /// The read fails with an I/O error. Many file systems become read-only in this case.
    #[default]
    Fail,
    /// The VM stops. The guest never sees an error.
    Stop,
}

impl DiskServerSpec {
    /// Returns the settings for an image with this name, with the defaults for everything else.
    pub fn new(image: impl Into<String>) -> Self {
        Self {
            image: image.into(),
            timeout_ms: None,
            on_timeout: OnDiskTimeout::default(),
        }
    }

    /// Returns the timeout of a read.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        timeout_of(self.timeout_ms)
    }
}

/// Returns the timeout of a read with this setting.
pub(crate) fn timeout_of(timeout_ms: Option<NonZeroU32>) -> Duration {
    timeout_ms.map_or(DEFAULT_TIMEOUT, |timeout| {
        Duration::from_millis(timeout.get().into())
    })
}

impl DiskSpec {
    /// Checks the settings of the disk server, if there is one.
    pub(crate) fn check_server(&self) -> Result<(), SpecError> {
        let Some(server) = &self.server else {
            return Ok(());
        };
        if PassedPath::parse(&self.path).is_some() {
            let problem = "Kiln connects to a disk server again after a restart, so it requires \
                           the path of its socket";
            return Err(SpecError::invalid(problem).within_field("path"));
        }
        let error = if !self.read_only && !self.has_overlay() {
            let problem = "the guest cannot write to an image from a disk server; add an \
                           `overlay` or a `temporary_overlay`, or set `read_only`";
            SpecError::invalid(problem)
        } else if !(1..=MAX_IMAGE_NAME).contains(&server.image.len()) {
            let problem = format!("the name must have 1 to {MAX_IMAGE_NAME} bytes");
            SpecError::invalid(problem).within_field("image")
        } else {
            return Ok(());
        };
        Err(error.within_field("server"))
    }
}

#[cfg(test)]
mod tests {
    use crate::VmSpec;

    use super::*;

    /// Returns the disk with these fields, or the error.
    fn disk(fields: &str) -> Result<DiskSpec, SpecError> {
        let toml = format!("boot.kernel = 'vmlinux'\ndisks = [{{ {fields} }}]");
        let mut spec = VmSpec::from_toml(&toml)?;
        spec.name_devices();
        spec.validate()?;
        Ok(spec.disks.remove(0))
    }

    #[test]
    fn a_disk_server_has_defaults() {
        let server = |fields| disk(fields).unwrap().server.unwrap();
        let default = server("path = 's', read_only = true, server.image = 'debian'");
        assert_eq!(default, DiskServerSpec::new("debian"));
        assert_eq!(default.timeout(), Duration::from_secs(60));
        let other = server(
            "path = 's', overlay = 'o', server = { image = 'a', timeout_ms = 5, on_timeout = 'stop' }",
        );
        assert_eq!(other.timeout(), Duration::from_millis(5));
        assert_eq!(other.on_timeout, OnDiskTimeout::Stop);
    }

    #[test]
    fn invalid_disk_servers_are_refused() {
        for (fields, pointer, problem) in [
            ("path = 's', server.image = 'a'", "server", "`overlay`"),
            (
                "path = 's', read_only = true, server.image = ''",
                "server/image",
                "4096 bytes",
            ),
            (
                "path = '/dev/fd/7', read_only = true, server.image = 'a'",
                "path",
                "the path of its socket",
            ),
        ] {
            let error = disk(fields).unwrap_err();
            assert_eq!(error.pointer(), format!("/disks/0/{pointer}"));
            assert!(error.to_string().contains(problem), "{error}");
        }
    }
}
