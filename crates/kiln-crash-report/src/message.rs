//! Messages in a buffer of fixed size, assembled without an allocation.

use std::fmt::{Arguments, Write};

use kiln_error_codes::ErrorCode;

/// The largest size of a message in bytes. A pipe accepts this size in one piece, and a signal
/// stack, which can be as small as 8 KiB, has room for it.
const SIZE: usize = 1024;

/// The share of the size for the reason. The advice after the reason must always fit.
const SIZE_OF_REASON: usize = 768;

/// The advice for a crash that only a bug in Kiln can cause.
pub(crate) const REPORT_THE_BUG: &str = concat!(
    "this is a bug in Kiln ",
    env!("CARGO_PKG_VERSION"),
    ", so please report it with this message"
);

/// An error message in the format of the command line.
#[derive(Debug)]
pub(crate) struct Message {
    /// The buffer with the text.
    bytes: [u8; SIZE],
    /// The length of the text in bytes.
    length: usize,
    /// The largest length of the text at present.
    limit: usize,
}

impl Message {
    /// Returns a message without a reason.
    pub(crate) fn new() -> Self {
        let mut message = Self {
            bytes: [0; SIZE],
            length: 0,
            limit: SIZE_OF_REASON,
        };
        message.add(format_args!("error: "));
        message
    }

    /// Appends to the reason. Text beyond the limit is cut off.
    pub(crate) fn add(&mut self, text: Arguments<'_>) {
        // `write_str` never fails.
        let _ = self.write_fmt(text);
    }

    /// Appends the name of a thread, in the format of the kernel.
    pub(crate) fn add_thread(&mut self, name: &[u8]) {
        let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
        self.add(format_args!("`"));
        for byte in name {
            // Kiln gives its threads ASCII names, but the main thread has the name of the file.
            let shown = if byte.is_ascii() { *byte } else { b'?' };
            self.add(format_args!("{}", char::from(shown)));
        }
        self.add(format_args!("`"));
    }

    /// Appends the advice, and returns the whole text.
    pub(crate) fn finish(&mut self, advice: &str) -> &[u8] {
        self.limit = SIZE;
        self.add(format_args!(
            "\n  fix: {advice}\n  more: kiln explain {}\n",
            ErrorCode::ProcessGone,
        ));
        self.bytes.get(..self.length).unwrap_or_default()
    }
}

impl Write for Message {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        for character in text.chars() {
            // The guest may influence the text, and must not send control codes to a terminal. Some
            // of them are not ASCII.
            let is_shown = !character.is_control() || character == '\n';
            let shown = if is_shown { character } else { '?' };
            let end = self.length.saturating_add(shown.len_utf8());
            let place = self.bytes.get_mut(self.length..end);
            let Some(place) = place.filter(|_| end <= self.limit) else {
                // Nothing may follow the cut.
                self.limit = self.length;
                break;
            };
            shown.encode_utf8(place);
            self.length = end;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_reason_leaves_room_for_the_advice() {
        let mut message = Message::new();
        message.add(format_args!("{}\x1b[2J", "long ".repeat(1000)));
        let text = String::from_utf8(message.finish(REPORT_THE_BUG).to_vec()).unwrap();
        assert!(text.starts_with("error: long long "), "{text}");
        assert!(
            text.ends_with("\n  more: kiln explain KILN-E0306\n"),
            "{text}"
        );
        assert!(text.len() <= SIZE);
    }

    #[test]
    fn nothing_in_a_message_controls_a_terminal() {
        let mut message = Message::new();
        message.add(format_args!("\x1b[2J\u{9b}2J in "));
        message.add_thread(b"a\x07\xffb\0rest");
        let text = String::from_utf8(message.finish(REPORT_THE_BUG).to_vec()).unwrap();
        assert!(text.starts_with("error: ?[2J?2J in `a??b`\n"), "{text}");
    }
}
