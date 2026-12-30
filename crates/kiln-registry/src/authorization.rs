//! The value of the header `Authorization`.

use std::fmt::{self, Debug, Formatter};

use serde::{Deserialize, Serialize};

use crate::base64;

/// The maximum length of a token, in bytes. Servers accept headers of up to 64 KiB at most.
const MAX_TOKEN_LENGTH: usize = 48 << 10;

/// A secret with which a client identifies itself.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Authorization(String);

impl Authorization {
    /// Returns the authorization with a user name and a password.
    pub(crate) fn of_user(name: &str, password: &str) -> Self {
        let pair = base64::encode(format!("{name}:{password}").as_bytes());
        Self(format!("Basic {pair}"))
    }

    /// Returns the authorization with a token, unless it contains characters that would change the
    /// request.
    pub(crate) fn of_token(token: &str) -> Option<Self> {
        let is_valid = !token.is_empty()
            && token.len() <= MAX_TOKEN_LENGTH
            && token.bytes().all(|byte| byte.is_ascii_graphic());
        is_valid.then(|| Self(format!("Bearer {token}")))
    }

    /// Returns the value of the header.
    pub(crate) fn header(&self) -> &str {
        &self.0
    }
}

/// Without the secret, which must not appear in a log.
impl Debug for Authorization {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("Authorization")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_has_a_name_and_a_password() {
        // The example in RFC 7617.
        let authorization = Authorization::of_user("Aladdin", "open sesame");
        assert_eq!(authorization.header(), "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
        assert_eq!(format!("{authorization:?}"), "Authorization");
    }

    #[test]
    fn a_token_cannot_change_the_request() {
        assert_eq!(
            Authorization::of_token("a.b-c").unwrap().header(),
            "Bearer a.b-c"
        );
        for token in ["", "a b", "a\r\nHost: b", "ä"] {
            assert_eq!(Authorization::of_token(token), None, "{token}");
        }
        let longest = "a".repeat(48 << 10);
        assert!(Authorization::of_token(&longest).is_some());
        assert_eq!(Authorization::of_token(&(longest + "a")), None);
    }
}
