//! Authentication with a registry.
//!
//! Most registries accept only tokens, also for public images. The first response of the registry
//! names a server that issues them. The client requests a token there for one repository and for
//! reading only, with the user name and the password if there are any.

use std::io::Read;

use serde::Deserialize;

use crate::authorization::Authorization;
use crate::challenge::Challenge;
use crate::credentials::Secret;
use crate::error::{Failure, RegistryError};
use crate::http_client::{HttpClient, Request, failure};
use crate::redirection::{Fetched, PlainHosts, fetch};
use crate::registry::{ServerMessage, limited};
use crate::url::{Url, encode_parameters};

/// The maximum size of a response with a token, in bytes.
const MAX_RESPONSE_SIZE: u64 = 1 << 20;

/// The name of this client for a token server that uses OAuth 2.
const CLIENT: &str = "kiln";

/// The response of a token server.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct TokenDocument {
    /// The token.
    token: Option<String>,
    /// The token under its name in OAuth 2.
    access_token: Option<String>,
}

impl TokenDocument {
    /// Reads the token.
    pub(crate) fn authorization(content: &[u8]) -> Option<Authorization> {
        let document: Self = serde_json::from_slice(content).ok()?;
        let tokens = [document.token, document.access_token];
        let token = tokens
            .into_iter()
            .flatten()
            .find(|token| !token.is_empty())?;
        Authorization::of_token(&token)
    }
}

/// What a client wants to read.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Access<'request> {
    /// The URL of the registry.
    pub(crate) registry: &'request Url,
    /// The host of the registry, as in the name of the image.
    pub(crate) name: &'request str,
    /// The path of the image in the registry.
    pub(crate) repository: &'request str,
    /// The complete name of the image.
    pub(crate) image: &'request str,
}

/// Obtains an authorization for a registry that has refused a request with `challenges`. Returns
/// nothing if the registry requires a secret and there is none.
pub(crate) fn authorize(
    client: &mut HttpClient<'_>,
    plain_hosts: &PlainHosts,
    access: Access<'_>,
    challenges: &[Challenge],
    secret: &Secret,
) -> Result<Option<Authorization>, Failure> {
    let find = |scheme: &str| {
        let mut challenges = challenges.iter();
        challenges.find(|challenge| challenge.scheme == scheme)
    };
    if let Secret::RegistryToken(token) = secret {
        return Ok(Authorization::of_token(token));
    }
    if let Some(challenge) = find("bearer") {
        return request_token(client, plain_hosts, access, challenge, secret).map(Some);
    }
    let Secret::Password { name, password } = secret else {
        return Ok(None);
    };
    let basic = find("basic").map(|_| Authorization::of_user(name, password));
    Ok(basic)
}

/// Requests a token.
fn request_token(
    client: &mut HttpClient<'_>,
    plain_hosts: &PlainHosts,
    access: Access<'_>,
    challenge: &Challenge,
    secret: &Secret,
) -> Result<Authorization, Failure> {
    let host = access.registry.origin.to_string();
    let realm = challenge.parameter("realm").and_then(Url::parse);
    let Some(realm) = realm.filter(|realm| plain_hosts.permit(access.registry, realm)) else {
        return Err(Failure::response(
            &host,
            "invalid address of a token server",
        ));
    };
    let scope = format!("repository:{}:pull", access.repository);
    let mut parameters = vec![("scope", scope.as_str())];
    parameters.extend(
        challenge
            .parameter("service")
            .map(|service| ("service", service)),
    );
    let fetched = send_request(client, plain_hosts, realm, parameters, secret)?;
    read_response(client, access, fetched)
}

/// Sends the request for a token to the token server `realm`, with the secret if there is one.
fn send_request<'request>(
    client: &mut HttpClient<'_>,
    plain_hosts: &PlainHosts,
    realm: Url,
    mut parameters: Vec<(&'request str, &'request str)>,
    secret: &'request Secret,
) -> Result<Fetched, Failure> {
    match secret {
        Secret::IdentityToken(token) => {
            parameters.extend([
                ("grant_type", "refresh_token"),
                ("client_id", CLIENT),
                ("refresh_token", token),
            ]);
            // A redirection would repeat the secret elsewhere, so it is not followed.
            let request = Request {
                form: Some(encode_parameters(&parameters)),
                ..Request::get(realm.clone())
            };
            let response = client.send(&request)?;
            Ok(Fetched {
                url: realm,
                response,
            })
        }
        Secret::Password { name, password } => {
            let user = Authorization::of_user(name, password);
            let url = realm.with_parameters(&parameters);
            fetch(client, plain_hosts, &url, Some(&user), &[])
        }
        Secret::None | Secret::RegistryToken(_) => {
            let url = realm.with_parameters(&parameters);
            fetch(client, plain_hosts, &url, None, &[])
        }
    }
}

/// Reads the token from the response of the token server.
fn read_response(
    client: &mut HttpClient<'_>,
    access: Access<'_>,
    mut fetched: Fetched,
) -> Result<Authorization, Failure> {
    let origin = fetched.url.origin.clone();
    let mut content = Vec::new();
    let read = limited(&mut fetched.response, MAX_RESPONSE_SIZE).read_to_end(&mut content);
    read.map_err(|error| failure(&origin, &error))?;
    let status = fetched.response.status;
    if status == 200 {
        let authorization = TokenDocument::authorization(&content);
        client.keep(&origin, fetched.response);
        let invalid = || Failure::response(&origin.to_string(), "no valid token");
        return authorization.ok_or_else(invalid);
    }
    let message = ServerMessage::read(&content);
    // OAuth 2 reports an invalid token with the status 400.
    if matches!(status, 400 | 401 | 403) {
        return Err(Failure::from(RegistryError::AccessDenied {
            registry: access.name.to_owned(),
            name: access.image.to_owned(),
            reason: message.0,
        }));
    }
    Err(message.failure(&origin.to_string(), access.name, status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_has_one_of_two_names() {
        let token = |content: &str| {
            let authorization = TokenDocument::authorization(content.as_bytes())?;
            Some(authorization.header().to_owned())
        };
        let expected = Some("Bearer abc".to_owned());
        assert_eq!(token(r#"{"token":"abc","expires_in":300}"#), expected);
        assert_eq!(token(r#"{"access_token":"abc"}"#), expected);
        assert_eq!(token(r#"{"token":"","access_token":"abc"}"#), expected);
        for invalid in ["", "{}", "[]", r#"{"token":"a b"}"#, r#"{"token":1}"#] {
            assert_eq!(token(invalid), None, "{invalid}");
        }
    }
}
