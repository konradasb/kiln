//! Lookup of values in the metadata document by path.

use serde_json::Value;

/// Returns the value at a path. The segments of the path are field names and list indices. Empty
/// segments are ignored.
pub(crate) fn find<'document>(document: &'document Value, path: &str) -> Option<&'document Value> {
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    parts.try_fold(document, |value, part| {
        let part = decode(part)?;
        match value {
            Value::Object(fields) => fields.get(&part),
            Value::Array(entries) => entries.get(part.parse::<usize>().ok()?),
            _ => None,
        }
    })
}

/// Returns the text representation of a value, which follows the convention of cloud providers:
///
/// - A string is returned without quotes.
/// - An object is returned as a list of its field names, one per line. Fields that are objects have
///   a trailing slash.
/// - All other values are returned as JSON.
pub(crate) fn as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(fields) => {
            let names = fields.iter().map(|(name, value)| {
                let end = if value.is_object() { "/" } else { "" };
                format!("{name}{end}")
            });
            names.collect::<Vec<_>>().join("\n")
        }
        other => other.to_string(),
    }
}

/// Decodes the percent-encoding of a path segment. Returns `None` if the result is not valid UTF-8.
fn decode(part: &str) -> Option<String> {
    let mut pieces = part.split('%');
    let mut bytes = pieces.next()?.as_bytes().to_vec();
    for piece in pieces {
        let (code, rest) = piece.split_at_checked(2)?;
        // `from_str_radix` would also accept a sign.
        let is_code = code.bytes().all(|digit| digit.is_ascii_hexdigit());
        bytes.push(u8::from_str_radix(code, 16).ok().filter(|_| is_code)?);
        bytes.extend(rest.as_bytes());
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_path_finds_what_is_there() {
        let document = json!({
            "hostname": "web",
            "with space/slash": 7,
            "latest": { "meta-data": { "02:00:00:00:00:01": { "id": 1 } }, "keys": ["a", "b"] },
        });
        let read = |path| find(&document, path).map(as_text);
        assert_eq!(read("/hostname").unwrap(), "web");
        assert_eq!(read("//hostname/").unwrap(), "web");
        assert_eq!(read("/").unwrap(), "hostname\nlatest/\nwith space/slash");
        assert_eq!(read("/latest").unwrap(), "keys\nmeta-data/");
        assert_eq!(read("/latest/meta-data/02:00:00:00:00:01/id").unwrap(), "1");
        assert_eq!(read("/latest/keys").unwrap(), r#"["a","b"]"#);
        assert_eq!(read("/latest/keys/1").unwrap(), "b");
        assert_eq!(read("/with%20space%2fslash").unwrap(), "7");
        for nothing in [
            "/host",
            "/hostname/x",
            "/latest/keys/2",
            "/latest/keys/x",
            "/%",
            "/%2",
            "/%+1",
            "/%ff",
            "/%é",
        ] {
            assert_eq!(read(nothing), None, "{nothing}");
        }
    }
}
