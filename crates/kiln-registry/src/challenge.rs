//! The header `WWW-Authenticate`, in which a registry says how a client must identify itself.

use std::iter::Peekable;
use std::str::Chars;

/// A way to authenticate.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Challenge {
    /// The scheme in lower case, such as `bearer`.
    pub(crate) scheme: String,
    /// The parameters, with names in lower case.
    parameters: Vec<(String, String)>,
}

impl Challenge {
    /// Returns a parameter.
    pub(crate) fn parameter(&self, name: &str) -> Option<&str> {
        let found = self.parameters.iter().find(|(other, _)| other == name);
        found.map(|(_, value)| value.as_str())
    }

    /// Reads all challenges in a header, separated by commas, as are their parameters. The rest of the
    /// header after a mistake is ignored.
    pub(crate) fn parse_all(header: &str) -> Vec<Self> {
        let mut characters = header.chars().peekable();
        let mut challenges = Vec::<Self>::new();
        loop {
            skip(&mut characters, |character| ", \t".contains(character));
            let name = take(&mut characters, is_token).to_ascii_lowercase();
            if name.is_empty() {
                return challenges;
            }
            skip(&mut characters, |character| " \t".contains(character));
            if characters.next_if_eq(&'=').is_none() {
                challenges.push(Self {
                    scheme: name,
                    parameters: Vec::new(),
                });
                continue;
            }
            skip(&mut characters, |character| " \t".contains(character));
            let value = match characters.next_if_eq(&'"') {
                Some(_) => quoted(&mut characters),
                None => Some(take(&mut characters, is_token)),
            };
            let (Some(challenge), Some(value)) = (challenges.last_mut(), value) else {
                return challenges;
            };
            challenge.parameters.push((name, value));
        }
    }
}

/// Returns whether a character can be a part of a name or of a value without quotation marks.
fn is_token(character: char) -> bool {
    character.is_ascii_graphic() && !",=\"".contains(character)
}

/// Skips characters.
fn skip(characters: &mut Peekable<Chars<'_>>, is_skipped: impl Fn(char) -> bool) {
    while characters.next_if(|next| is_skipped(*next)).is_some() {}
}

/// Returns the next characters of a kind.
fn take(characters: &mut Peekable<Chars<'_>>, is_taken: impl Fn(char) -> bool) -> String {
    let mut text = String::new();
    while let Some(character) = characters.next_if(|next| is_taken(*next)) {
        text.push(character);
    }
    text
}

/// Returns a value up to its closing quotation mark, or nothing if it has none.
fn quoted(characters: &mut Peekable<Chars<'_>>) -> Option<String> {
    let mut text = String::new();
    loop {
        match characters.next()? {
            '"' => return Some(text),
            '\\' => text.push(characters.next()?),
            character => text.push(character),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_challenge_has_a_scheme_and_parameters() {
        let header = r#"Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:a/b:pull,push""#;
        let challenges = Challenge::parse_all(header);
        let [challenge] = &challenges[..] else {
            panic!("{challenges:?}");
        };
        assert_eq!(challenge.scheme, "bearer");
        let realm = challenge.parameter("realm");
        assert_eq!(realm, Some("https://auth.docker.io/token"));
        assert_eq!(
            challenge.parameter("scope"),
            Some("repository:a/b:pull,push")
        );
        assert_eq!(challenge.parameter("error"), None);
    }

    #[test]
    fn a_header_can_have_several_challenges() {
        let challenges =
            Challenge::parse_all(r#"Negotiate, BASIC Realm = "a \"b\"" , bearer realm=c"#);
        let found: Vec<_> = challenges
            .iter()
            .map(|challenge| (challenge.scheme.as_str(), challenge.parameter("realm")))
            .collect();
        let expected = [
            ("negotiate", None),
            ("basic", Some("a \"b\"")),
            ("bearer", Some("c")),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn the_rest_after_a_mistake_is_ignored() {
        assert_eq!(Challenge::parse_all(""), []);
        assert_eq!(Challenge::parse_all("=a"), []);
        assert_eq!(Challenge::parse_all("realm=a, Basic"), []);
        let challenges = Challenge::parse_all(r#"Basic realm="a"#);
        assert_eq!(challenges[0].parameter("realm"), None);
    }
}
