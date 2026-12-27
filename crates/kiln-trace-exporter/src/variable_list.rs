//! The list format of environment variables, such as `OTEL_RESOURCE_ATTRIBUTES`.

/// Parses a list of the form `key=value,key=value`. Values can contain percent-encoded characters.
/// Returns `None` if an entry has no key, no `=` or an invalid value.
pub(crate) fn parse(text: &str) -> Option<Vec<(String, String)>> {
    let entries = text.split(',').map(str::trim);
    let entries = entries.filter(|entry| !entry.is_empty());
    let entries = entries.map(|entry| {
        let (key, value) = entry.split_once('=')?;
        let key = key.trim();
        let value = percent_decoded(value.trim())?;
        (!key.is_empty()).then(|| (key.to_owned(), value))
    });
    entries.collect()
}

/// Decodes percent-encoded characters.
fn percent_decoded(text: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            if !digits.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let digits = str::from_utf8(&digits).ok()?;
            decoded.push(u8::from_str_radix(digits, 16).ok()?);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_list_has_keys_and_values() {
        let list = parse(" host.name=a , deployment=b%2Cc%3D%c4%97,empty=,").unwrap();
        let list: Vec<_> = list.iter().map(|(key, value)| (&**key, &**value)).collect();
        assert_eq!(
            list,
            [("host.name", "a"), ("deployment", "b,c=ė"), ("empty", "")]
        );
        assert_eq!(parse(""), Some(Vec::new()));
        for text in ["a", "=b", "a=%", "a=%4", "a=%+1", "a=%ff"] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    proptest! {
        #[test]
        fn any_text_is_parsed_without_a_panic(text in ".{0,40}") {
            let _ = parse(&text);
        }
    }
}
