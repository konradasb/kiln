//! Certificate authorities for one registry.
//!
//! A company often signs the certificate of its registry itself. Docker and Podman then expect the
//! certificate of the authority in a directory with the name of the registry, so that no other server
//! is trusted because of it.

use std::path::{Path, PathBuf};
use std::{env, fs};

/// The directories for all users.
const DIRECTORIES: [&str; 2] = ["/etc/docker/certs.d", "/etc/containers/certs.d"];

/// The directories for one user, relative to the home directory.
const DIRECTORIES_IN_HOME: [&str; 2] = [".config/docker/certs.d", ".config/containers/certs.d"];

/// Returns the files with authorities for a registry, such as `registry.example:5000`.
pub(crate) fn files_for(registry: &str) -> Vec<PathBuf> {
    let home = env::var_os("HOME").filter(|path| !path.is_empty());
    let in_home = home.iter().flat_map(|home| {
        let directories = DIRECTORIES_IN_HOME.iter();
        directories.map(move |directory| Path::new(home).join(directory))
    });
    let directories = DIRECTORIES.iter().map(PathBuf::from).chain(in_home);
    directories
        .flat_map(|directory| files_in(&directory.join(registry)))
        .collect()
}

/// Returns the files with authorities in a directory, in the order of their names. Other files belong
/// to certificates of the client.
fn files_in(directory: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    let paths = entries.map(|entry| entry.path());
    let is_authority = |path: &PathBuf| path.extension().is_some_and(|suffix| suffix == "crt");
    let mut files: Vec<_> = paths.filter(is_authority).collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_certificates_of_authorities_are_found() {
        let directory = env::temp_dir().join(format!("kiln-authorities-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        for name in ["b.crt", "a.crt", "client.cert", "client.key", "crt"] {
            fs::write(directory.join(name), "").unwrap();
        }
        let expected = ["a.crt", "b.crt"].map(|name| directory.join(name));
        assert_eq!(files_in(&directory), expected);
        fs::remove_dir_all(&directory).unwrap();
        assert_eq!(files_in(&directory), [""; 0].map(PathBuf::from));
    }
}
