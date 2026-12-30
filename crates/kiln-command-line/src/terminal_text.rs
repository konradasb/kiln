//! Terminal output of untrusted text.

use std::fmt::Write;

/// Replaces control characters with their JSON escape sequences, except newlines. The result for a
/// JSON document is an equivalent document, because JSON contains control characters only in
/// strings.
pub(crate) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() && character != '\n' {
            // A write to a string cannot fail.
            let _ = write!(escaped, "\\u{:04x}", u32::from(character));
        } else {
            escaped.push(character);
        }
    }
    escaped
}

/// Replaces all control characters, for text that is a part of a line. A newline in it could
/// imitate another line.
pub(crate) fn escape_line(text: &str) -> String {
    escape(text).replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(escape("ab\nė"), "ab\nė");
        assert_eq!(escape("\u{1b}[2J\r"), "\\u001b[2J\\u000d");
        assert_eq!(escape_line("a\nb\r"), "a\\nb\\u000d");
        // This single character also starts a control sequence.
        let text = serde_json::to_string("\u{9b}2J").unwrap();
        assert_eq!(escape(&text), "\"\\u009b2J\"");
        assert_eq!(
            serde_json::from_str::<String>(&escape(&text)).unwrap(),
            "\u{9b}2J"
        );
    }
}
