//! Disk servers for the layers of a disk.
//!
//! A layer from a server is an entry of `layers` like any other: a path. The path begins with that
//! of the socket, and the rest is the name of the image. `layers` therefore stays a list of paths,
//! and can contain files and images in any order.

use std::iter;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::disk_server::{MAX_IMAGE_NAME, timeout_of};
use crate::error::Step;
use crate::paths::{self, PathField};
use crate::{DiskSpec, HostUse, OnDiskTimeout, PassedPath, SpecError};

/// A disk server that provides layers on demand.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LayerServerSpec {
    /// The path of the Unix socket of the disk server.
    #[schemars(extend("x-kiln-host-resource" = [HostUse::CONNECT]))]
    pub socket: PathBuf,
    /// How long a read of the guest waits for the server, in milliseconds. The same limit applies
    /// to the connection for each layer before the guest runs. The default is 60000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<NonZeroU32>,
    /// The action if a read exceeds the timeout.
    #[serde(default)]
    pub on_timeout: OnDiskTimeout,
}

impl LayerServerSpec {
    /// Returns the settings for the server at this socket, with the defaults for everything else.
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            timeout_ms: None,
            on_timeout: OnDiskTimeout::default(),
        }
    }

    /// Returns the timeout of a read.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        timeout_of(self.timeout_ms)
    }

    /// Returns the entry of `layers` for an image of this server.
    #[must_use]
    pub fn layer(&self, image: &str) -> PathBuf {
        self.socket.join(image)
    }

    /// Checks that Kiln can connect to the socket at any time.
    ///
    /// # Errors
    ///
    /// Fails if the socket is a passed descriptor.
    pub fn check(&self) -> Result<(), SpecError> {
        if PassedPath::parse(&self.socket).is_none() {
            return Ok(());
        }
        let problem = "Kiln creates a connection for each layer, so it requires the path of the \
                       socket";
        Err(SpecError::invalid(problem).within_field("socket"))
    }

    /// Checks that the path of the socket is absolute.
    ///
    /// # Errors
    ///
    /// Fails if the path is relative.
    pub fn require_absolute_paths(&self) -> Result<(), SpecError> {
        paths::require_absolute(self.clone().paths_mut())
    }

    /// Returns the path of the socket with the location of its field.
    pub(crate) fn paths_mut(&mut self) -> impl Iterator<Item = PathField<'_>> {
        iter::once((vec![Step::Field("socket".into())], &mut self.socket))
    }

    /// Returns the part of a path below the socket, if the path is an image of this server.
    fn image_in<'path>(&self, layer: &'path Path) -> Option<&'path Path> {
        layer.strip_prefix(&self.socket).ok()
    }
}

impl DiskSpec {
    /// Returns the server and the name of the image for an entry of `layers`, or `None` if the
    /// layer is a file.
    #[must_use]
    pub fn served_layer<'spec>(
        &'spec self,
        layer: &'spec Path,
    ) -> Option<(&'spec LayerServerSpec, &'spec str)> {
        let server = self.layer_server.as_ref()?;
        Some((server, server.image_in(layer)?.to_str()?))
    }

    /// Replaces the disk server of the layers. The layers from the previous server keep their
    /// names, and come from the new one.
    pub fn set_layer_server(&mut self, server: LayerServerSpec) {
        if let Some(previous) = self.layer_server.take() {
            for layer in &mut self.layers {
                if let Some(image) = previous.image_in(layer) {
                    *layer = server.socket.join(image);
                }
            }
        }
        self.layer_server = Some(server);
    }

    /// Checks the disk server of the layers, if there is one, and the names of its images.
    pub(crate) fn check_layer_server(&self) -> Result<(), SpecError> {
        let Some(server) = &self.layer_server else {
            return Ok(());
        };
        server
            .check()
            .map_err(|error| error.within_field("layer_server"))?;
        for (position, layer) in self.layers.iter().enumerate() {
            let Some(image) = server.image_in(layer) else {
                continue;
            };
            let name = image.to_str().unwrap_or_default();
            if !(1..=MAX_IMAGE_NAME).contains(&name.len()) {
                let problem = format!(
                    "a layer from a disk server is the path of the socket, followed by `/` and \
                     the name of the image, which must have 1 to {MAX_IMAGE_NAME} bytes of UTF-8"
                );
                let error = SpecError::invalid(problem).within(Step::Entry(position));
                return Err(error.within_field("layers"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VmSpec;

    /// Returns the disk with these fields, or the error.
    fn disk(fields: &str) -> Result<DiskSpec, SpecError> {
        let toml = format!("boot.kernel = 'vmlinux'\ndisks = [{{ path = 'base', {fields} }}]");
        let mut spec = VmSpec::from_toml(&toml)?;
        spec.name_devices();
        spec.validate()?;
        Ok(spec.disks.remove(0))
    }

    /// Returns the images of the layers, or `None` for each file.
    fn images(disk: &DiskSpec) -> Vec<Option<&str>> {
        let layers = disk.layers.iter();
        let images = layers.map(|layer| Some(disk.served_layer(layer)?.1));
        images.collect()
    }

    #[test]
    fn a_layer_below_the_socket_is_an_image() {
        let mut disk = disk(
            "overlay = 'o', layer_server.socket = '/run/s', \
             layers = ['/run/s/a/disk-root', '/run/sa', '/run/s/b']",
        )
        .unwrap();
        assert_eq!(images(&disk), [Some("a/disk-root"), None, Some("b")]);
        let server = disk.layer_server.clone().unwrap();
        assert_eq!(server, LayerServerSpec::new("/run/s"));
        assert_eq!(server.timeout(), Duration::from_secs(60));
        assert_eq!(server.layer("b"), disk.layers[2]);

        disk.set_layer_server(LayerServerSpec::new("/other"));
        let layers = ["/other/a/disk-root", "/run/sa", "/other/b"].map(PathBuf::from);
        assert_eq!(disk.layers, layers);
        assert_eq!(images(&disk), [Some("a/disk-root"), None, Some("b")]);
        disk.layer_server = None;
        assert_eq!(images(&disk), [None; 3]);
    }

    #[test]
    fn relative_paths_have_the_same_directory() {
        let mut spec = VmSpec::from_toml(
            "boot.kernel = 'k'\n\
             disks = [{ path = 'b', overlay = 'o', layers = ['s/a'], layer_server.socket = 's' }]",
        )
        .unwrap();
        spec.resolve_paths(Path::new("/vm"));
        let disk = &spec.disks[0];
        assert_eq!(disk.layers, [PathBuf::from("/vm/s/a")]);
        assert_eq!(images(disk), [Some("a")]);
    }

    #[test]
    fn invalid_layer_servers_are_refused() {
        let long = format!(
            "overlay = 'o', layer_server.socket = '/s', layers = ['l', '/s/{}']",
            "a".repeat(MAX_IMAGE_NAME + 1)
        );
        for (fields, pointer) in [
            (
                "overlay = 'o', layer_server.socket = '/dev/fd/7'",
                "layer_server/socket",
            ),
            (
                "overlay = 'o', layer_server.socket = '/s', layers = ['/s']",
                "layers/0",
            ),
            (&long, "layers/1"),
            (
                "read_only = true, layer_server.socket = '/s', layers = ['/s/a']",
                "layers",
            ),
        ] {
            let error = disk(fields).unwrap_err();
            assert_eq!(error.pointer(), format!("/disks/0/{pointer}"), "{error}");
        }
    }
}
