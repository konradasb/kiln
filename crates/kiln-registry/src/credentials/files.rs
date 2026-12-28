//! The files in which Docker and Podman store credentials.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A function that returns the value of an environment variable.
type Variables<'environment> = &'environment dyn Fn(&str) -> Option<OsString>;

/// Returns the paths of the files that can exist, in the order of their use: the file of Docker,
/// and then those of Podman, Buildah and Skopeo.
pub(super) fn paths(variables: Variables<'_>) -> Vec<PathBuf> {
    let directory = |name| {
        let value = variables(name).filter(|value| !value.is_empty());
        value.map(PathBuf::from)
    };
    let in_home = |path: &str| Some(directory("HOME")?.join(path));
    let docker = directory("DOCKER_CONFIG").or_else(|| in_home(".docker"));
    let docker = docker.map(|directory| directory.join("config.json"));
    let containers = |directory: &Path| directory.join("containers/auth.json");
    let podman = match directory("REGISTRY_AUTH_FILE") {
        Some(file) => [Some(file), None],
        None => [
            // `podman login` writes this file, which disappears at the next reboot.
            directory("XDG_RUNTIME_DIR").as_deref().map(containers),
            directory("XDG_CONFIG_HOME")
                .or_else(|| in_home(".config"))
                .as_deref()
                .map(containers),
        ],
    };
    docker
        .into_iter()
        .chain(podman.into_iter().flatten())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the paths for these environment variables.
    fn paths_with(variables: &[(&str, &str)]) -> Vec<String> {
        let value = |name: &str| {
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| OsString::from(value))
        };
        let paths = paths(&value);
        paths
            .iter()
            .map(|path| path.display().to_string())
            .collect()
    }

    #[test]
    fn the_file_of_docker_is_first() {
        assert_eq!(
            paths_with(&[("HOME", "/home/a"), ("XDG_RUNTIME_DIR", "/run/user/1")]),
            [
                "/home/a/.docker/config.json",
                "/run/user/1/containers/auth.json",
                "/home/a/.config/containers/auth.json",
            ]
        );
        assert_eq!(paths_with(&[("HOME", "")]), [""; 0]);
    }

    #[test]
    fn variables_select_other_files() {
        assert_eq!(
            paths_with(&[
                ("HOME", "/home/a"),
                ("DOCKER_CONFIG", "/docker"),
                ("XDG_CONFIG_HOME", "/settings"),
            ]),
            ["/docker/config.json", "/settings/containers/auth.json"]
        );
        assert_eq!(
            paths_with(&[
                ("DOCKER_CONFIG", "/docker"),
                ("REGISTRY_AUTH_FILE", "/secrets/auth.json"),
                ("XDG_RUNTIME_DIR", "/run/user/1"),
            ]),
            ["/docker/config.json", "/secrets/auth.json"]
        );
    }
}
