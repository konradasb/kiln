//! Requests that a server redirects to another one.
//!
//! Registries redirect the download of a layer to a storage service. The target is chosen by the
//! server, so a redirection must neither carry the secret of the registry to another server nor
//! turn the encryption off.

use crate::authorization::Authorization;
use crate::connection::Connection;
use crate::error::Failure;
use crate::http_client::{HttpClient, Request};
use crate::response::Response;
use crate::url::{Scheme, Url};

/// The maximum number of redirections in a row.
const MAX_REDIRECTIONS: usize = 10;

/// The permission to use servers without TLS.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct PlainHosts {
    /// A host other than this one, for which the user has allowed it.
    pub(crate) allowed: Option<String>,
}

impl PlainHosts {
    /// Returns whether a server can send this client to `url`. It must use TLS, unless the server
    /// itself is one without TLS and the other is allowed too.
    pub(crate) fn permit(&self, from: &Url, url: &Url) -> bool {
        let is_allowed = self.allowed.as_ref() == Some(&url.origin.host);
        url.origin.scheme == Scheme::Https
            || from.origin.scheme == Scheme::Http && (url.origin.is_loopback() || is_allowed)
    }
}

/// The response to a request after all redirections.
#[derive(Debug)]
pub(crate) struct Fetched {
    /// The URL that has responded.
    pub(crate) url: Url,
    /// The response.
    pub(crate) response: Response<Connection>,
}

/// Sends a request with a secret, and follows redirections. Only the server of the first URL
/// receives the secret, and only until it redirects to another server, which could choose the next
/// URL.
pub(crate) fn fetch(
    client: &mut HttpClient<'_>,
    plain_hosts: &PlainHosts,
    url: &Url,
    mut authorization: Option<&Authorization>,
    headers: &[(&'static str, String)],
) -> Result<Fetched, Failure> {
    let mut current = url.clone();
    for _ in 0..=MAX_REDIRECTIONS {
        authorization = authorization.filter(|_| current.origin == url.origin);
        let request = Request {
            authorization,
            headers: headers.to_vec(),
            ..Request::get(current.clone())
        };
        let response = client.send(&request)?;
        if !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(Fetched {
                url: current,
                response,
            });
        }
        let host = current.origin.to_string();
        let target = response.header("location").and_then(|to| current.join(to));
        let Some(target) = target else {
            return Err(Failure::response(&host, "invalid redirection"));
        };
        if !plain_hosts.permit(&current, &target) {
            let reason = format!("redirection to {} without TLS", target.origin);
            return Err(Failure::response(&host, reason));
        }
        client.keep(&current.origin, response);
        current = target;
    }
    let host = url.origin.to_string();
    Err(Failure::response(&host, "too many redirections"))
}
