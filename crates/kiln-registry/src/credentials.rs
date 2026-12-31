//! The credentials of the user, from the configurations of Docker and Podman.
//!
//! `docker login` stores them in `~/.docker/config.json`, or passes them to a *credential helper*.
//! `podman login` has a file of its own in the same format. A helper is a program such as
//! `docker-credential-ecr-login`, which also creates passwords that are valid for a short time.
//! This module starts such programs, so it does not work in a confined process.

mod files;
mod helper;

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;
use std::{env, fmt, fs};

use kiln_oci_image::ImageReference;
use serde::Deserialize;

use crate::base64;

/// The key of Docker Hub in the configuration, for historical reasons.
const DOCKER_HUB_KEY: &str = "https://index.docker.io/v1/";

/// The hosts of Docker Hub. The first one is in the names of images.
const DOCKER_HUB_HOSTS: [&str; 3] = ["docker.io", "index.docker.io", "registry-1.docker.io"];

/// The user name of a helper that returns an identity token.
const TOKEN_USER: &str = "<token>";

/// A secret for a registry.
#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) enum Secret {
    /// The user has no account.
    #[default]
    None,
    /// A user name and a password.
    Password {
        /// The name.
        name: String,
        /// The password.
        password: String,
    },
    /// A token that a token server exchanges for another one.
    IdentityToken(String),
    /// A token for the registry itself.
    RegistryToken(String),
}

impl Secret {
    /// Returns the secret with a user name and a password. Without both, there is no account: a
    /// script has probably stored the values of unset variables.
    fn of_user(name: String, password: String) -> Self {
        if name.is_empty() && password.is_empty() {
            Self::None
        } else {
            Self::Password { name, password }
        }
    }
}

/// Without the values, which must not appear in a log.
impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::None => "None",
            Self::Password { .. } => "Password",
            Self::IdentityToken(_) => "IdentityToken",
            Self::RegistryToken(_) => "RegistryToken",
        })
    }
}

/// The credentials for a registry, or none.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Credentials {
    /// The secret.
    pub(crate) secret: Secret,
    /// The reason why the credentials could not be read. Public images do not need them, so this is
    /// an error only if the registry denies access.
    pub(crate) problem: Option<String>,
}

/// A configuration. The parser ignores its other parts.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Configuration {
    /// The secrets, by registry. A key of Podman can also contain the first part of the names of
    /// images, such as `quay.io/team`.
    auths: BTreeMap<String, Entry>,
    /// The helpers, by registry.
    cred_helpers: BTreeMap<String, String>,
    /// The helper for all other registries.
    creds_store: String,
}

/// The secrets for a registry in the configuration. Docker writes an empty entry if a helper has
/// the secret.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Entry {
    /// The user name and the password in Base64, separated by a colon.
    auth: String,
    /// The user name.
    username: String,
    /// The password.
    password: String,
    /// A token that a token server exchanges.
    identitytoken: String,
    /// A token for the registry.
    registrytoken: String,
}

impl Entry {
    /// Returns the secret.
    fn secret(&self) -> Result<Secret, String> {
        if !self.identitytoken.is_empty() {
            return Ok(Secret::IdentityToken(self.identitytoken.clone()));
        }
        if !self.registrytoken.is_empty() {
            return Ok(Secret::RegistryToken(self.registrytoken.clone()));
        }
        if self.auth.is_empty() {
            return Ok(if self.username.is_empty() {
                Secret::None
            } else {
                Secret::Password {
                    name: self.username.clone(),
                    password: self.password.clone(),
                }
            });
        }
        let pair = base64::decode(self.auth.trim()).and_then(|pair| String::from_utf8(pair).ok());
        let pair = pair.as_deref().and_then(|pair| pair.split_once(':'));
        let (name, password) = pair.ok_or("its value `auth` is invalid")?;
        // Older versions of Docker append a zero.
        let password = password.trim_end_matches('\0');
        Ok(Secret::of_user(name.to_owned(), password.to_owned()))
    }
}

/// A function that asks a helper for the secret of a registry.
type HelperCall<'call> = &'call dyn Fn(&str, &str) -> Result<Secret, String>;

impl Credentials {
    /// Finds the credentials of the current user for an image. This can start a program.
    #[must_use]
    pub fn of_user(image: &ImageReference) -> Self {
        let name = format!("{}/{}", image.registry(), image.repository());
        let mut first_problem = None;
        for path in files::paths(&|variable| env::var_os(variable)) {
            let found = Self::in_file(&path, &name);
            if found.secret != Secret::None {
                return found;
            }
            first_problem = first_problem.or(found.problem);
        }
        Self {
            secret: Secret::None,
            problem: first_problem,
        }
    }

    /// Finds the credentials for an image in a file, which does not have to exist.
    fn in_file(path: &Path, image: &str) -> Self {
        let content = match fs::read(path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Self::default(),
            Err(error) => return Self::missing(format!("{}: {error}", path.display())),
        };
        let found = Self::in_configuration(&content, image, &helper::secret_from);
        found.unwrap_or_else(|problem| Self::missing(format!("{}: {problem}", path.display())))
    }

    /// Returns no credentials, with the problem.
    fn missing(problem: String) -> Self {
        Self {
            secret: Secret::None,
            problem: Some(problem),
        }
    }

    /// Finds the credentials for an image, such as `quay.io/team/app`, in a configuration.
    fn in_configuration(
        content: &[u8],
        image: &str,
        ask_helper: HelperCall<'_>,
    ) -> Result<Self, String> {
        let configuration: Configuration = serde_json::from_slice(content)
            .map_err(|error| format!("this is not a valid configuration ({error})"))?;
        let registry = image.split('/').next().unwrap_or_default();
        let mut helpers = configuration.cred_helpers.iter();
        let helper = helpers.find(|(key, _)| host_of(key) == host_of(registry));
        let helper = helper.map_or(&configuration.creds_store, |(_, helper)| helper);
        let mut problem = None;
        if !helper.is_empty() {
            let key = if host_of(registry) == host_of(DOCKER_HUB_KEY) {
                DOCKER_HUB_KEY
            } else {
                registry
            };
            match ask_helper(helper, key) {
                Ok(Secret::None) => {}
                Ok(secret) => {
                    return Ok(Self {
                        secret,
                        problem: None,
                    });
                }
                Err(error) => problem = Some(error),
            }
        }
        let entries = configuration.auths.iter();
        let entries = entries.filter_map(|(key, entry)| Some((matched_length(key, image)?, entry)));
        let mut entries: Vec<_> = entries.collect();
        entries.sort_by_key(|(length, _)| Reverse(*length));
        // An entry with a secret is better than an empty one for another spelling of the host.
        for (_, entry) in entries {
            let secret = entry.secret()?;
            if secret != Secret::None {
                return Ok(Self {
                    secret,
                    problem: None,
                });
            }
        }
        Ok(Self {
            secret: Secret::None,
            problem,
        })
    }
}

/// Returns how much of the name of an image the key of an entry contains after the host, in bytes.
/// Returns `None` if the key is for other images.
fn matched_length(key: &str, image: &str) -> Option<usize> {
    let (registry, repository) = image.split_once('/').unwrap_or((image, ""));
    if host_of(key) != host_of(registry) {
        return None;
    }
    let path = match key.split_once('/') {
        // The path in a URL, and in the oldest keys of Docker, is that of the API.
        Some((_, path)) if !key.contains("://") && !matches!(path, "v1/" | "v2/") => path,
        _ => "",
    };
    let rest = repository.strip_prefix(path)?;
    let is_whole = path.is_empty() || rest.is_empty() || rest.starts_with('/');
    is_whole.then_some(path.len())
}

/// Returns the host in the key of a registry, which can be a URL.
fn host_of(key: &str) -> &str {
    let without_scheme = ["https://", "http://"]
        .iter()
        .find_map(|scheme| key.strip_prefix(scheme));
    let host = without_scheme.unwrap_or(key).split('/').next();
    let host = host.unwrap_or_default();
    let [docker_hub, ..] = DOCKER_HUB_HOSTS;
    if DOCKER_HUB_HOSTS.contains(&host) {
        docker_hub
    } else {
        host
    }
}

/// Reads a configuration without a helper, for the fuzz target. Returns whether it has a secret for
/// Docker Hub.
#[cfg(any(test, feature = "verification"))]
pub(crate) fn parse(content: &[u8]) -> bool {
    let credentials =
        Credentials::in_configuration(content, "docker.io/library/alpine", &|_, _| {
            Ok(Secret::None)
        });
    credentials.is_ok_and(|credentials| !matches!(credentials.secret, Secret::None))
}

#[cfg(test)]
mod tests;
