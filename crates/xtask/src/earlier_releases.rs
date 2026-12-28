//! The earlier releases of Kiln for the tests of upgrades.
//!
//! `docs/versions-and-support.md` promises compatibility with the two minor releases before the
//! current version. Each of them therefore adds itself here after its publication, and removes the
//! oldest one.

use std::fs;
use std::path::Path;

use crate::architecture::Architecture;
use crate::pinned_download::{ArchiveFormat, Asset, Contents, DownloadError};

/// The versions, with the checksum of the archive for each architecture that the release supports.
const RELEASES: &[(&str, &[(Architecture, &str)])] = &[(
    "1.0.0",
    &[
        (
            Architecture::X86_64,
            "3460c6baeaae43cbcd1f32b31bcc30b26d4b48c8fbb47aca3ab5f2582ec0a421",
        ),
        (
            Architecture::Aarch64,
            "ce4687ea8758907a1194eb3aad9d856442da10db349bc823ead3874ddf616aea",
        ),
    ],
)];

/// Installs the programs of each release for an architecture in a subdirectory with its version.
/// The directory is empty if no release supports the architecture.
pub(crate) fn install(architecture: Architecture, directory: &Path) -> Result<(), DownloadError> {
    fs::create_dir_all(directory).map_err(|source| DownloadError::File {
        path: directory.to_owned(),
        source,
    })?;
    for (version, checksums) in RELEASES {
        for (_, sha256) in checksums.iter().filter(|(name, _)| *name == architecture) {
            asset(version, architecture, sha256).install(&directory.join(version))?;
        }
    }
    Ok(())
}

/// Returns the archive with the program and the agent of a release.
fn asset(version: &str, architecture: Architecture, sha256: &'static str) -> Asset {
    let name = architecture.name();
    Asset {
        url: format!(
            "https://github.com/konradasb/kiln/releases/download/v{version}/kiln-{name}.tar.gz"
        ),
        sha256,
        contents: Contents::Archive(
            ArchiveFormat::TarGzip,
            vec![
                ("kiln/kiln".to_owned(), "kiln"),
                ("kiln/kiln-agent".to_owned(), "kiln-agent"),
            ],
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::RELEASES;
    use crate::process;

    #[test]
    fn the_two_latest_minor_releases_are_listed() {
        let notes = process::workspace_root().join("docs/releases");
        let mut published: Vec<[u32; 2]> = fs::read_dir(notes)
            .unwrap()
            .filter_map(|entry| {
                let name = entry.unwrap().file_name().into_string().unwrap();
                let (major, minor) = name.strip_suffix(".0.md")?.split_once('.')?;
                Some([major.parse().unwrap(), minor.parse().unwrap()])
            })
            .collect();
        published.sort_unstable();
        // The preparation of a minor release adds its notes and sets its version before the
        // publication.
        if env!("CARGO_PKG_VERSION_PATCH") == "0" {
            published.pop();
        }
        let latest = &published[published.len().saturating_sub(2)..];
        let latest = latest
            .iter()
            .map(|[major, minor]| format!("{major}.{minor}.0"));
        let listed = RELEASES.iter().map(|(version, _)| (*version).to_owned());
        assert!(
            listed.eq(latest),
            "add the latest published release to RELEASES"
        );
    }
}
