//! Access tokens for gateways.

use std::fmt::{self, Debug, Formatter};
use std::path::PathBuf;

use kiln_tls::{certificate_bundle, public_client_config};
use rustls::ClientConfig;

use super::RemoteError;

/// The credentials of a client for a gateway that identifies its clients by access tokens.
#[derive(Clone)]
pub struct TokenCredentials {
    /// The access token, which the client sends as a bearer token
    /// ([RFC 6750](https://www.rfc-editor.org/rfc/rfc6750)). White space at both ends is ignored,
    /// so the content of a file can be used unchanged. The `Debug` output does not contain the
    /// token.
    pub token: String,
    /// The PEM file with the certificates of the authorities that sign the certificate of the
    /// gateway. The client then trusts no other authority. Without a file, it trusts those of the
    /// operating system, or those in the file that the environment variable `SSL_CERT_FILE` names.
    pub host_authority: Option<PathBuf>,
}

impl TokenCredentials {
    /// Reads the certificates, and returns the TLS configuration of the client.
    pub(super) fn client_config(&self) -> Result<ClientConfig, RemoteError> {
        let authority = self.host_authority.clone().or_else(certificate_bundle);
        let authority = authority.ok_or(RemoteError::NoHostAuthority)?;
        Ok(public_client_config(Some(&authority), &[])?)
    }
}

impl Debug for TokenCredentials {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TokenCredentials")
            .field("host_authority", &self.host_authority)
            .finish_non_exhaustive()
    }
}

/// A valid access token.
#[derive(Clone)]
pub(super) struct AccessToken(String);

impl AccessToken {
    /// Checks a token. Any other character could change the request.
    pub(super) fn parse(token: &str) -> Result<Self, RemoteError> {
        let token = token.trim_ascii();
        let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~+/=".contains(&byte);
        if token.is_empty() || !token.bytes().all(is_allowed) {
            return Err(RemoteError::InvalidToken);
        }
        Ok(Self(token.to_owned()))
    }

    /// Returns the header with the token, terminated by CRLF.
    pub(super) fn header(&self) -> String {
        format!("Authorization: Bearer {}\r\n", self.0)
    }
}

/// Without the token, which must not appear in a log.
impl Debug for AccessToken {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccessToken")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_cannot_change_the_request() {
        let token = AccessToken::parse(" aB1-._~+/==\n").unwrap();
        assert_eq!(token.header(), "Authorization: Bearer aB1-._~+/==\r\n");
        for token in ["", "\n", "a b", "a\r\nHost: b", "\u{e4}", "a,b"] {
            let error = AccessToken::parse(token).unwrap_err();
            assert!(matches!(error, RemoteError::InvalidToken), "{token}");
        }
    }

    #[test]
    fn debug_output_does_not_contain_the_token() {
        let credentials = TokenCredentials {
            token: "secret".to_owned(),
            host_authority: None,
        };
        let token = AccessToken::parse(&credentials.token).unwrap();
        assert!(!format!("{credentials:?} {token:?}").contains("secret"));
    }
}
