//! Tests with a registry in this process.

use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::{env, process};

use kiln_oci_image::verification::MemoryImage;
use kiln_oci_image::{Architecture, Digest, ImageReference};
use kiln_tls::TestAuthority;

use crate::connection::TlsSetup;
use crate::credentials::Secret;
use crate::verification::{TestRegistry, TestRequest, TestResponse, serve_image};
use crate::{Credentials, ImageDocuments, LayerFile, Registry, RegistryError, Transport};

mod authentication;
mod downloads;
mod names;
mod proxies;
mod redirections;

/// A directory that is removed at the end of the test.
struct Directory(PathBuf);

impl Directory {
    /// Creates a directory.
    fn new() -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("kiln-registry-{}-{number}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Returns an image with layers of different sizes. Their content is not an archive.
fn image() -> MemoryImage {
    let layer = |size: usize, byte: u8| -> Vec<u8> {
        let bytes = (0..size).map(|position| position.to_le_bytes()[1] ^ byte);
        bytes.collect()
    };
    MemoryImage::new(&[
        layer(300_000, 1),
        layer(10, 2),
        layer(0, 3),
        layer(200_000, 4),
    ])
}

/// Returns the name of the test image in a registry.
fn reference(registry: &TestRegistry) -> ImageReference {
    format!("{}/app:1", registry.host()).parse().unwrap()
}

/// Returns a client of a registry.
fn client(reference: &ImageReference, secret: Secret) -> Registry {
    let credentials = Credentials {
        secret,
        problem: None,
    };
    Registry::of(reference, Transport::Automatic, credentials).unwrap()
}

/// Finds the test image without credentials.
fn find(registry: &TestRegistry) -> Result<ImageDocuments, RegistryError> {
    let reference = reference(registry);
    client(&reference, Secret::None).find_image(&reference, Architecture::HOST)
}

/// Downloads all layers of an image to files, and compares them.
fn download(client: &Registry, reference: &ImageReference) -> Result<(), RegistryError> {
    let documents = client.find_image(reference, Architecture::HOST)?;
    let image = documents.image(Architecture::HOST).unwrap();
    let directory = Directory::new();
    let path = |digest: &Digest| directory.0.join(digest.digits());
    let layers: Vec<_> = image.layer_files().collect();
    let files: Vec<_> = layers
        .iter()
        .map(|(digest, _)| File::create(path(digest)).unwrap())
        .collect();
    let targets: Vec<_> = layers
        .iter()
        .zip(&files)
        .map(|((digest, size), file)| LayerFile {
            digest: *digest,
            size: *size,
            file,
        })
        .collect();
    client.download_layers(reference, &documents, &targets)?;
    for (digest, _) in &layers {
        assert_eq!(Digest::of(&fs::read(path(digest)).unwrap()), *digest);
    }
    Ok(())
}
