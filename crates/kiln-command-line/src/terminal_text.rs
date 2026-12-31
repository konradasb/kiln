//! Terminal output of untrusted text.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::{mem, str};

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

/// An output that applies [`escape`] to text that arrives in pieces.
#[derive(Debug)]
pub(crate) struct EscapedOutput<W> {
    /// The output.
    output: W,
    /// The start of a character whose end has not arrived yet.
    incomplete: Vec<u8>,
}

impl<W: Write> EscapedOutput<W> {
    /// Returns an output that writes to `output`.
    pub(crate) fn new(output: W) -> Self {
        Self {
            output,
            incomplete: Vec::new(),
        }
    }
}

impl<W: Write> Write for EscapedOutput<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut text = mem::take(&mut self.incomplete);
        text.extend_from_slice(bytes);
        let mut escaped = String::new();
        let mut chunks = text.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            escaped.push_str(&escape(chunk.valid()));
            let invalid = chunk.invalid();
            let error = str::from_utf8(invalid).err();
            let may_continue = error.is_some_and(|error| error.error_len().is_none());
            if may_continue && chunks.peek().is_none() {
                self.incomplete = invalid.to_vec();
            } else if !invalid.is_empty() {
                escaped.push(char::REPLACEMENT_CHARACTER);
            }
        }
        self.output.write_all(escaped.as_bytes())?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_in_pieces_is_escaped() {
        let text = "a\u{1b}[2J\u{9b}ė\n€b".as_bytes();
        for size in 1..=text.len() {
            let mut written = Vec::new();
            let mut output = EscapedOutput::new(&mut written);
            for piece in text.chunks(size) {
                output.write_all(piece).unwrap();
            }
            let written = String::from_utf8(written).unwrap();
            assert_eq!(written, "a\\u001b[2J\\u009bė\n€b", "{size}");
        }
        let mut written = Vec::new();
        let mut output = EscapedOutput::new(&mut written);
        output.write_all(b"a\xe2\x82b\xff").unwrap();
        output.write_all(b"c\xe2").unwrap();
        assert_eq!(written, "a\u{fffd}b\u{fffd}c".as_bytes());
    }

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
