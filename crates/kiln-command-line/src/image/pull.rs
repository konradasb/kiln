//! `kiln image pull`, and the download of an image that another command needs.

mod progress;

use std::io::Write;

use clap::{Args, ValueEnum};
use kiln_error_codes::ErrorCode;
use kiln_image_store::{ImageStore, Imported, StoreError, StoredImage};
use kiln_oci_image::{Digest, ImageReference};
use kiln_registry::{Credentials, Registry, Transport};

use super::{failure, write_names};
use crate::Error;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::open_file_limit::raise_open_file_limit;
use progress::Progress;

/// The arguments of `kiln image pull`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln image pull alpine
  kiln image pull ghcr.io/example/app:1.2 quay.io/example/db
  kiln image pull --plain-http registry.lan:5000/app

A name without a registry is on Docker Hub, and a name without a tag has the tag `latest`. A name with
a digest, such as `alpine@sha256:...`, always means the same image.

The command downloads the image for the architecture of this host, and checks all digests. If the store
already contains the newest image for the name, the command downloads only its description. The
credentials are those of `docker login` or `podman login`, including credential helpers.

If the command is interrupted, the next one continues the download within 24 hours.

A registry on this host, such as `localhost:5000`, is used without TLS.")]
pub(super) struct Pull {
    /// Names of images.
    #[arg(required = true, value_name = "IMAGE")]
    images: Vec<ImageReference>,
    /// Use the registry without TLS. Everyone on the network can then read the credentials and
    /// change the image.
    #[arg(long)]
    plain_http: bool,
}

/// When a command downloads an image before it starts a VM.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub(crate) enum PullPolicy {
    /// If the store does not contain the image.
    #[default]
    Missing,
    /// Always, if the registry has a newer image for the name.
    Always,
    /// Never.
    Never,
}

impl Pull {
    /// Downloads the images, and prints their names. If one fails, continues with the others.
    pub(super) fn run(&self, store: &ImageStore, output: &mut dyn Write) -> Result<(), Error> {
        let transport = if self.plain_http {
            Transport::PlainHttp
        } else {
            Transport::Automatic
        };
        let mut failures = Vec::new();
        for reference in &self.images {
            match pull(store, reference, transport) {
                Ok(imported) => write_names(output, &imported)?,
                Err(failure) => failures.push(failure),
            }
        }
        Error::unless_empty(failures)
    }
}

/// Returns the image with a name or a digest. Downloads it first if `policy` requires it.
pub(crate) fn find_or_pull(
    policy: PullPolicy,
    store: &ImageStore,
    name: &str,
) -> Result<StoredImage, Failure> {
    let found = store.find(name);
    // `sha256:0123...` could also be a tag of a repository with the name `sha256`.
    let is_digest = name.parse::<Digest>().is_ok();
    let reference = name.parse::<ImageReference>();
    let should_pull = match (&found, policy) {
        (_, PullPolicy::Never) | (Ok(_), PullPolicy::Missing) => false,
        (Err(error), _) => matches!(error, StoreError::NotFound(_)) && !is_digest,
        // An image that was found by its digest cannot have a newer version.
        (Ok(image), PullPolicy::Always) => reference
            .as_ref()
            .is_ok_and(|name| image.names.contains(name)),
    };
    if !should_pull {
        return found.map_err(|error| failure(&error));
    }
    let reference = reference.map_err(|error| Failure {
        code: ErrorCode::ContainerImageNotFound,
        detail: error.to_string(),
        fix: None,
    })?;
    Ok(pull(store, &reference, Transport::Automatic)?.image)
}

/// Downloads an image. A signal such as Ctrl-C ends this process only after the incomplete disk has
/// been removed. A later command can continue the download of the layers.
fn pull(
    store: &ImageStore,
    reference: &ImageReference,
    transport: Transport,
) -> Result<Imported, Failure> {
    // A credential helper can ask the user for a password, so signals still end this process at
    // once.
    let credentials = Credentials::of_user(reference);
    let registry = Registry::of(reference, transport, credentials);
    let registry = registry.map_err(|error| failure(&error.into()))?;
    raise_open_file_limit();
    let signals = DeferredSignals::block()?;
    let progress = Progress::new(reference.familiar());
    let observe = |step| {
        progress.show(step);
        signals.are_absent()
    };
    let imported = store.pull(reference, &registry, &observe);
    drop(progress);
    imported.map_err(|error| failure(&error))
}
