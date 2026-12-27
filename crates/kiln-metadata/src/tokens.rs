//! Session tokens, which every request for metadata must contain.
//!
//! Tokens protect against server-side request forgery. An attacker who makes a program in the guest
//! fetch a URL usually controls neither the method nor the headers of the request.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::rand::{GetRandomFlags, getrandom};

/// The maximum number of tokens. Many programs request a new token for each request.
const MAX_TOKENS: usize = 1024;

/// The issued tokens, oldest first.
#[derive(Debug, Default)]
pub(crate) struct Tokens(VecDeque<Token>);

/// An issued token.
#[derive(Debug)]
struct Token {
    /// The random value.
    value: u128,
    /// The expiry time.
    end: Instant,
}

impl Tokens {
    /// Issues a token with this lifetime. At the limit, the oldest token becomes invalid.
    pub(crate) fn issue(&mut self, lifetime: Duration, now: Instant) -> Result<String, Errno> {
        let mut random = [0; 16];
        getrandom(&mut random, GetRandomFlags::empty())?;
        let value = u128::from_ne_bytes(random);
        self.0.retain(|token| now < token.end);
        if self.0.len() >= MAX_TOKENS {
            self.0.pop_front();
        }
        let end = now.checked_add(lifetime).unwrap_or(now);
        self.0.push_back(Token { value, end });
        Ok(format!("{value:032x}"))
    }

    /// Returns whether the text is a valid token.
    pub(crate) fn accept(&self, text: &[u8], now: Instant) -> bool {
        let value = str::from_utf8(text)
            .ok()
            .filter(|text| text.len() == 32)
            .and_then(|text| u128::from_str_radix(text, 16).ok());
        value.is_some_and(|value| {
            let mut tokens = self.0.iter();
            tokens.any(|token| token.value == value && now < token.end)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_can_be_used_until_its_end() {
        let mut tokens = Tokens::default();
        let now = Instant::now();
        let token = tokens.issue(Duration::from_secs(5), now).unwrap();
        assert!(tokens.accept(token.as_bytes(), now));
        assert!(tokens.accept(token.as_bytes(), now + Duration::from_secs(4)));
        assert!(!tokens.accept(token.as_bytes(), now + Duration::from_secs(5)));
        assert!(!tokens.accept(b"", now));
        assert!(!tokens.accept(&token.as_bytes()[1..], now));
        assert!(!tokens.accept(&[b'0'; 32], now));
    }

    #[test]
    fn the_oldest_token_makes_room() {
        let mut tokens = Tokens::default();
        let now = Instant::now();
        let mut issue = || tokens.issue(Duration::from_secs(5), now).unwrap();
        let first = issue();
        let second = issue();
        (0..MAX_TOKENS - 1).for_each(|_| drop(issue()));
        assert!(!tokens.accept(first.as_bytes(), now));
        assert!(tokens.accept(second.as_bytes(), now));
        assert_eq!(tokens.0.len(), MAX_TOKENS);
    }
}
