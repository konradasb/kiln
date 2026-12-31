//! A registry, and the way from the name of an image to its documents.

use std::env;
use std::io::{self, Read};
use std::sync::{Mutex, PoisonError};

use kiln_oci_image::{
    Architecture, BlobSource, Digest, Image, ImageError, ImageReference, MAX_DOCUMENT_SIZE,
    ManifestDocument,
};
use serde::{Deserialize, Serialize};

use crate::authorities;
use crate::authorization::Authorization;
use crate::challenge::Challenge;
use crate::connection::{ConnectionSetup, TlsSetup};
use crate::credentials::Credentials;
use crate::error::{Cause, Failure, RegistryError};
use crate::http_client::{HttpClient, failure};
use crate::proxy::ProxySetup;
use crate::redirection::{Fetched, PlainHosts, fetch};
use crate::retry::{Phase, repeat};
use crate::token::{Access, authorize};
use crate::url::Url;

/// The registry of Docker in the names of images.
const DOCKER_HUB: &str = "docker.io";

/// The server of this registry.
const DOCKER_HUB_SERVER: &str = "registry-1.docker.io";

/// The maximum number of indexes before a manifest.
const MAX_INDEX_DEPTH: usize = 4;

/// The types of documents that a registry may return for a name. Without this header, some
/// registries convert the manifest to the oldest format.
const DOCUMENT_TYPES: &str = "application/vnd.oci.image.index.v1+json, \
    application/vnd.oci.image.manifest.v1+json, \
    application/vnd.docker.distribution.manifest.list.v2+json, \
    application/vnd.docker.distribution.manifest.v2+json";

/// The maximum size of a response with an error, in bytes.
const MAX_MESSAGE_SIZE: u64 = 64 << 10;

/// The maximum length of the text of a server in an error, in characters.
const MAX_MESSAGE_LENGTH: usize = 300;

/// The protocol for the connection to a registry.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Transport {
    /// HTTPS, except for a registry on this host, which is used without TLS as in Docker.
    #[default]
    Automatic,
    /// HTTP without TLS. Everyone on the network can read the credentials.
    PlainHttp,
}

/// The documents of an image, whose digests are verified.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ImageDocuments {
    /// The manifest.
    manifest: String,
    /// The configuration.
    configuration: String,
    /// The authorization for the download of the layers.
    authorization: Option<Authorization>,
}

impl ImageDocuments {
    /// Returns the image.
    ///
    /// # Errors
    ///
    /// Fails if the documents do not describe an image for the architecture.
    pub fn image(&self, architecture: Architecture) -> Result<Image, ImageError> {
        Image::from_manifest(self.manifest.as_bytes(), self, architecture)
    }
}

/// The manifest refers to one document, whose digest the reader compares again.
impl BlobSource for ImageDocuments {
    type Reader = io::Cursor<Vec<u8>>;

    fn open(&self, _: &Digest) -> io::Result<Self::Reader> {
        Ok(io::Cursor::new(self.configuration.clone().into_bytes()))
    }
}

/// A registry with the credentials of the user.
#[derive(Debug)]
pub struct Registry {
    /// The host, as in the names of images.
    name: String,
    /// The root of the server.
    url: Url,
    /// The servers without TLS.
    plain_hosts: PlainHosts,
    /// The way to the servers.
    pub(crate) setup: ConnectionSetup,
    /// The credentials.
    credentials: Credentials,
}

impl Registry {
    /// Returns the registry of an image. Reads the certificate authorities and the proxy of the
    /// host, but connects to nothing.
    ///
    /// # Errors
    ///
    /// Fails if the name of the registry is not valid in a URL.
    pub fn of(
        reference: &ImageReference,
        transport: Transport,
        credentials: Credentials,
    ) -> Result<Self, RegistryError> {
        let name = reference.registry();
        let server = if name == DOCKER_HUB {
            DOCKER_HUB_SERVER
        } else {
            name
        };
        let invalid = || RegistryError::NotReachable {
            host: name.to_owned(),
            reason: "the name of the registry is invalid".to_owned(),
        };
        let url = |scheme: &str| Url::parse(&format!("{scheme}://{server}/")).ok_or_else(invalid);
        let plain = url("http")?;
        let is_plain = transport == Transport::PlainHttp;
        let allowed = is_plain.then(|| plain.origin.host.clone());
        let url = if is_plain || plain.origin.is_loopback() {
            plain
        } else {
            url("https")?
        };
        Ok(Self {
            name: name.to_owned(),
            url,
            plain_hosts: PlainHosts { allowed },
            setup: ConnectionSetup {
                tls: TlsSetup::new(
                    kiln_tls::certificate_bundle().as_deref(),
                    &authorities::files_for(name),
                ),
                proxies: ProxySetup::new(&|variable| env::var_os(variable)),
            },
            credentials,
        })
    }

    /// Finds an image for an architecture, and downloads its documents.
    ///
    /// # Errors
    ///
    /// Fails if the registry cannot be reached, if it denies access, or if it has no such image.
    pub fn find_image(
        &self,
        reference: &ImageReference,
        architecture: Architecture,
    ) -> Result<ImageDocuments, RegistryError> {
        let session = Session::new(self, reference, None);
        let mut client = HttpClient::new(&self.setup);
        let found = session.find_image(&mut client, reference, architecture);
        found.map_err(|failure| self.explain(failure))
    }

    /// Uses TLS for a registry on this host, for tests.
    #[cfg(test)]
    pub(crate) fn use_tls(&mut self) {
        self.url.origin.scheme = crate::url::Scheme::Https;
    }

    /// Returns the error for the user. Explains a denied access with a problem of the credentials.
    pub(crate) fn explain(&self, failure: Failure) -> RegistryError {
        let mut error = failure.error;
        if let RegistryError::AccessDenied { reason, .. } = &mut error
            && let Some(problem) = &self.credentials.problem
        {
            *reason = format!("Kiln has no credentials, because {problem}");
        }
        error
    }
}

/// Requests for one image. Several threads can use a session, each with a client of its own.
#[derive(Debug)]
pub(crate) struct Session<'registry> {
    /// The registry.
    registry: &'registry Registry,
    /// The path of the image in the registry.
    repository: String,
    /// The complete name of the image.
    image: String,
    /// The path of the document that the name of the image refers to.
    first_document: String,
    /// The current authorization.
    authorization: Mutex<Option<Authorization>>,
}

impl<'registry> Session<'registry> {
    /// Returns a session.
    fn new(
        registry: &'registry Registry,
        reference: &ImageReference,
        authorization: Option<Authorization>,
    ) -> Self {
        let selector = match (reference.digest(), reference.tag()) {
            (Some(digest), _) => digest.to_string(),
            (None, tag) => tag.unwrap_or_default().to_owned(),
        };
        Self {
            registry,
            first_document: format!("manifests/{selector}"),
            repository: reference.repository().to_owned(),
            image: reference.to_string(),
            authorization: Mutex::new(authorization),
        }
    }

    /// Returns a session that continues after the download of the documents.
    pub(crate) fn after(
        registry: &'registry Registry,
        reference: &ImageReference,
        documents: &ImageDocuments,
    ) -> Self {
        Self::new(registry, reference, documents.authorization.clone())
    }

    /// Follows the indexes from the name of an image to its manifest.
    fn find_image(
        &self,
        client: &mut HttpClient<'_>,
        reference: &ImageReference,
        architecture: Architecture,
    ) -> Result<ImageDocuments, Failure> {
        let mut digest = reference.digest().copied();
        let mut path = self.first_document.clone();
        for _ in 0..=MAX_INDEX_DEPTH {
            let manifest = self.document(client, &path, "manifest", digest.as_ref())?;
            match ManifestDocument::read(manifest.as_bytes(), architecture)? {
                ManifestDocument::Index(next) => {
                    path = format!("manifests/{next}");
                    digest = Some(next);
                }
                ManifestDocument::Manifest(digest) => {
                    let path = format!("blobs/{digest}");
                    let name = "configuration";
                    let configuration = self.document(client, &path, name, Some(&digest))?;
                    let authorization = self.authorization();
                    return Ok(ImageDocuments {
                        manifest,
                        configuration,
                        authorization,
                    });
                }
            }
        }
        Err(ImageError::IndexDepth.into())
    }

    /// Downloads a document, and compares its digest if it is known.
    fn document(
        &self,
        client: &mut HttpClient<'_>,
        path: &str,
        name: &'static str,
        digest: Option<&Digest>,
    ) -> Result<String, Failure> {
        let headers = [("Accept", DOCUMENT_TYPES.to_owned())];
        // The configuration has another type.
        let headers = headers.get(usize::from(path.starts_with("blobs/"))..);
        let phase = if path == self.first_document {
            Phase::Start
        } else {
            Phase::Transfer
        };
        let content = repeat(phase, || {
            let mut fetched = self.get(client, path, headers.unwrap_or_default())?;
            let origin = fetched.url.origin.clone();
            let mut content = Vec::new();
            let limit = MAX_DOCUMENT_SIZE.saturating_add(1);
            let read = limited(&mut fetched.response, limit).read_to_end(&mut content);
            read.map_err(|error| failure(&origin, &error))?;
            client.keep(&origin, fetched.response);
            Ok(content)
        })?;
        if u64::try_from(content.len()).is_ok_and(|size| size > MAX_DOCUMENT_SIZE) {
            return Err(ImageError::DocumentSize(name).into());
        }
        if let Some(expected) = digest {
            check_digest(&format!("the {name}"), expected, &Digest::of(&content))?;
        }
        let invalid = |_| RegistryError::Image(format!("the {name} of the image is not a text"));
        Ok(String::from_utf8(content).map_err(invalid)?)
    }

    /// Requests a part of the image. Authenticates if the registry requires it.
    ///
    /// The response has the status 200, 206 or 416.
    pub(crate) fn get(
        &self,
        client: &mut HttpClient<'_>,
        path: &str,
        headers: &[(&'static str, String)],
    ) -> Result<Fetched, Failure> {
        let target = format!("/v2/{}/{path}", self.repository);
        let url = self.registry.url.with_target(target);
        let hosts = &self.registry.plain_hosts;
        let used = self.authorization();
        let fetched = fetch(client, hosts, &url, used.as_ref(), headers)?;
        if fetched.response.status != 401 || fetched.url.origin != url.origin {
            return self.checked(path, fetched);
        }
        let challenges = fetched.response.headers("www-authenticate");
        let challenges: Vec<_> = challenges.flat_map(Challenge::parse_all).collect();
        let renewed = self.renew(client, used.as_ref(), &challenges)?;
        if renewed.is_none() {
            return self.checked(path, fetched);
        }
        let fetched = fetch(client, hosts, &url, renewed.as_ref(), headers)?;
        self.checked(path, fetched)
    }

    /// Returns the current authorization.
    fn authorization(&self) -> Option<Authorization> {
        let authorization = self.authorization.lock();
        let authorization = authorization.unwrap_or_else(PoisonError::into_inner);
        authorization.clone()
    }

    /// Replaces the authorization `used`, which the registry has refused, unless another thread has
    /// already done so. Tokens are valid for a few minutes only.
    fn renew(
        &self,
        client: &mut HttpClient<'_>,
        used: Option<&Authorization>,
        challenges: &[Challenge],
    ) -> Result<Option<Authorization>, Failure> {
        let current = self.authorization.lock();
        let mut current = current.unwrap_or_else(PoisonError::into_inner);
        if current.as_ref() != used {
            return Ok(current.clone());
        }
        let registry = self.registry;
        let access = Access {
            registry: &registry.url,
            name: &registry.name,
            repository: &self.repository,
            image: &self.image,
        };
        let secret = &registry.credentials.secret;
        *current = authorize(client, &registry.plain_hosts, access, challenges, secret)?;
        Ok(current.clone())
    }

    /// Returns the response to a request for this path, or the failure for its status.
    fn checked(&self, path: &str, mut fetched: Fetched) -> Result<Fetched, Failure> {
        let status = fetched.response.status;
        if matches!(status, 200 | 206 | 416) {
            return Ok(fetched);
        }
        let mut content = Vec::new();
        // The status is more important than the text.
        let _ = limited(&mut fetched.response, MAX_MESSAGE_SIZE).read_to_end(&mut content);
        let message = ServerMessage::read(&content);
        let registry = self.registry.name.clone();
        let name = self.image.clone();
        let host = fetched.url.origin.to_string();
        if fetched.url.origin == self.registry.url.origin {
            match status {
                404 if path == self.first_document => {
                    return Err(RegistryError::NotFound { registry, name }.into());
                }
                404 => {
                    let ServerMessage(text) = message;
                    let separator = if text.is_empty() { "" } else { ": " };
                    let reason = format!("a part of `{name}` is missing, {path}{separator}{text}");
                    return Err(Failure::response(&host, reason));
                }
                401 | 403 => {
                    let reason = message.0;
                    let error = RegistryError::AccessDenied {
                        registry,
                        name,
                        reason,
                    };
                    return Err(error.into());
                }
                _ => {}
            }
        } else if matches!(status, 401 | 403) {
            // The URL of a storage service expires. The registry returns a new one.
            return Err(Failure {
                cause: Cause::Interruption,
                ..message.failure(&host, &registry, status)
            });
        }
        Err(message.failure(&host, &registry, status))
    }
}

/// Fails if a part does not have the expected digest.
pub(crate) fn check_digest(
    part: &str,
    expected: &Digest,
    actual: &Digest,
) -> Result<(), RegistryError> {
    if expected == actual {
        return Ok(());
    }
    Err(RegistryError::WrongDigest {
        part: part.to_owned(),
        expected: *expected,
        actual: *actual,
    })
}

/// Returns a reader that ends after a number of bytes.
pub(crate) fn limited(source: &mut impl Read, limit: u64) -> impl Read {
    source.take(limit)
}

/// The text of a server for an error. It is empty if there is none.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ServerMessage(pub(crate) String);

/// An error of a registry, or of a token server.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ErrorDocument {
    /// The errors of a registry.
    errors: Vec<ErrorEntry>,
    /// The text of some token servers.
    details: String,
    /// The text in OAuth 2.
    error_description: String,
}

/// An error in the list of a registry.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ErrorEntry {
    /// The text.
    message: String,
}

impl ServerMessage {
    /// Reads the text in a response.
    pub(crate) fn read(content: &[u8]) -> Self {
        let document: ErrorDocument = serde_json::from_slice(content).unwrap_or_default();
        let errors = document.errors.into_iter().map(|error| error.message);
        let mut texts = errors.chain([document.details, document.error_description]);
        let text = texts.find(|text| !text.is_empty()).unwrap_or_default();
        Self(text.chars().take(MAX_MESSAGE_LENGTH).collect())
    }

    /// Returns the failure for a status that has the same meaning for all servers.
    pub(crate) fn failure(self, host: &str, registry: &str, status: u16) -> Failure {
        if status == 429 {
            let registry = registry.to_owned();
            let reason = self.0;
            return RegistryError::RateLimit { registry, reason }.into();
        }
        let mut reason = format!("status {status}");
        if !self.0.is_empty() {
            reason.push_str(": ");
            reason.push_str(&self.0);
        }
        let is_temporary = matches!(status, 408 | 500..=599);
        let failure = Failure::response(host, reason);
        Failure {
            cause: if is_temporary {
                Cause::Interruption
            } else {
                Cause::Final
            },
            ..failure
        }
    }
}
