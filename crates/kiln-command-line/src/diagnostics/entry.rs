//! The formats of a log message.

use std::fmt::{self, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use kiln_trace::{SpanId, TraceId};
use kiln_units::rfc3339;
use log::{Level, Record};
use serde::Serialize;

use super::call_sites::Suppressed;
use super::{MAX_MESSAGE_LENGTH, TARGET};
use crate::failure::Failure;
use crate::terminal_text::{escape, escape_line};

/// The start of a failure in the text format.
const FAILURE: &str = "error: ";

/// A message of the log.
#[derive(Debug)]
pub(super) struct Entry<'message> {
    /// The level.
    level: Level,
    /// The module that has logged the message.
    target: &'message str,
    /// The message.
    message: String,
    /// The text for people, if it is not the message with its level.
    text: Option<String>,
    /// The number of suppressed messages, if the message reports it.
    suppressed: Option<u64>,
    /// The failure, if the message is one.
    failure: Option<&'message Failure>,
}

/// A line in JSON. The field names are part of the interface (`docs/INTERFACE.md`).
#[derive(Debug, Serialize)]
struct JsonLine<'message> {
    /// The time in UTC.
    time: String,
    /// The level.
    level: String,
    /// The module that has logged the message.
    target: &'message str,
    /// The message.
    message: &'message str,
    /// The name of the VM.
    #[serde(skip_serializing_if = "Option::is_none")]
    vm: Option<&'message str>,
    /// The trace of the current request.
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_id: Option<TraceId>,
    /// The span of the current operation.
    #[serde(skip_serializing_if = "Option::is_none")]
    span_id: Option<SpanId>,
    /// The number of suppressed messages.
    #[serde(skip_serializing_if = "Option::is_none")]
    suppressed: Option<u64>,
    /// The error code.
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    /// The fix of the error.
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<&'message str>,
}

impl<'message> Entry<'message> {
    /// Returns the entry for a message of a module.
    pub(super) fn of_record(record: &'message Record<'_>) -> Self {
        Self {
            target: record.target(),
            ..Self::new(
                record.level(),
                truncated(*record.args(), MAX_MESSAGE_LENGTH),
            )
        }
    }

    /// Returns the entry that reports suppressed messages.
    pub(super) fn suppressed(suppressed: Suppressed) -> Entry<'static> {
        let Suppressed {
            count,
            example,
            level,
            target,
        } = suppressed;
        let message =
            format!("{count} similar messages of {target} suppressed, such as: {example}");
        Entry {
            suppressed: Some(count),
            ..Entry::new(level, message)
        }
    }

    /// Returns the entry for a notice, which has no level in the text format.
    pub(super) fn notice(message: fmt::Arguments<'_>) -> Self {
        let message = message.to_string();
        Self {
            text: Some(message.clone()),
            ..Self::new(Level::Info, message)
        }
    }

    /// Returns the entry for a failure.
    pub(super) fn failure(failure: &'message Failure) -> Self {
        Self {
            text: Some(failure.to_string()),
            failure: Some(failure),
            ..Self::new(Level::Error, failure.detail.clone())
        }
    }

    /// Returns an entry with only a level and a message.
    fn new(level: Level, message: String) -> Self {
        Self {
            level,
            target: TARGET,
            message,
            text: None,
            suppressed: None,
            failure: None,
        }
    }

    /// Returns the text for people, with the name of the VM after the level. A logged message is
    /// always one line, because it can contain text of the guest.
    pub(super) fn to_text(&self, vm: Option<&str>) -> String {
        let vm = vm.map_or_else(String::new, |vm| format!("{vm}: "));
        if let Some(text) = &self.text {
            // It can have several lines, but must not control the terminal.
            let text = escape(text);
            return match text.strip_prefix(FAILURE) {
                Some(rest) if self.failure.is_some() => format!("{FAILURE}{vm}{rest}"),
                _ => format!("{vm}{text}"),
            };
        }
        let message = escape_line(&self.message);
        let level = self.level.as_str().to_ascii_lowercase();
        format!("{level}: {vm}{message}")
    }

    /// Returns the JSON object.
    pub(super) fn to_json(&self, vm: Option<&str>) -> String {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let context = kiln_trace::current();
        let line = JsonLine {
            time: rfc3339(now.unwrap_or_default()),
            level: self.level.as_str().to_ascii_lowercase(),
            target: self.target,
            message: &self.message,
            vm,
            trace_id: context.map(|context| context.trace),
            span_id: context.map(|context| context.span),
            suppressed: self.suppressed,
            code: self.failure.map(|failure| failure.code.to_string()),
            fix: self.failure.and_then(|failure| failure.fix.as_deref()),
        };
        // The serialisation of these types cannot fail.
        let line = serde_json::to_string(&line).unwrap_or_default();
        // JSON permits some control characters that a terminal interprets.
        escape(&line)
    }
}

/// Returns the message in a line of a log in either format.
pub(crate) fn message_of_line(line: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Message {
        message: String,
    }
    match serde_json::from_str::<Message>(line) {
        Ok(Message { message }) => message,
        Err(_) => line.strip_prefix(FAILURE).unwrap_or(line).to_owned(),
    }
}

/// Formats a message, up to a length in bytes.
pub(super) fn truncated(message: fmt::Arguments<'_>, limit: usize) -> String {
    /// A text that ignores everything beyond the limit.
    struct Limited {
        text: String,
        limit: usize,
    }
    impl Write for Limited {
        fn write_str(&mut self, piece: &str) -> fmt::Result {
            let left = self.limit.saturating_sub(self.text.len());
            let end = piece.floor_char_boundary(left);
            self.text.push_str(piece.get(..end).unwrap_or_default());
            if end < piece.len() {
                // Nothing may follow after a gap.
                self.limit = self.text.len();
            }
            Ok(())
        }
    }
    let mut limited = Limited {
        text: String::new(),
        limit,
    };
    // Only a broken implementation of `Display` fails.
    let _ = limited.write_fmt(message);
    limited.text
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;
    use kiln_trace::TraceContext;
    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::*;

    /// Returns the two formats of a logged message.
    fn formats(message: &str) -> (String, Value) {
        let arguments = format_args!("{message}");
        let mut record = Record::builder();
        let record = record.level(Level::Warn).target("kiln_net");
        let record = record.args(arguments).build();
        let entry = Entry::of_record(&record);
        let line = entry.to_json(Some("web"));
        assert!(!line.contains(char::is_control), "{line}");
        (entry.to_text(None), serde_json::from_str(&line).unwrap())
    }

    #[test]
    fn a_line_in_json_contains_the_vm_and_the_span() {
        let context = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let entered = kiln_trace::enter(TraceContext::parse(context));
        let (text, mut json) = formats("bad queue");
        drop(entered);
        assert_eq!(text, "warn: bad queue");
        let time = json["time"].take();
        assert!(time.as_str().unwrap().ends_with('Z'), "{time}");
        let expected = json!({
            "time": null,
            "level": "warn",
            "target": "kiln_net",
            "message": "bad queue",
            "vm": "web",
            "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
            "span_id": "00f067aa0ba902b7",
        });
        assert_eq!(json, expected);
        assert_eq!(formats("bad queue").1["trace_id"], Value::Null);
    }

    #[test]
    fn a_failure_has_its_code() {
        let failure = Failure {
            code: ErrorCode::VmNotFound,
            detail: "no `web`".to_owned(),
            fix: Some("create it".to_owned()),
        };
        let entry = Entry::failure(&failure);
        assert_eq!(entry.to_text(None), failure.to_string());
        let line = entry.to_json(None);
        let json: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(json["level"], "error");
        assert_eq!(json["code"], "KILN-E0302");
        assert_eq!(json["fix"], "create it");
        assert_eq!(message_of_line(&line), "no `web`");
        assert_eq!(message_of_line("error: no `web`"), "no `web`");
    }

    #[test]
    fn a_line_of_text_names_the_vm_after_the_level() {
        let failure = Failure {
            code: ErrorCode::VmNotFound,
            detail: "no kernel".to_owned(),
            fix: None,
        };
        let text = Entry::failure(&failure).to_text(Some("web"));
        assert!(text.starts_with("error: web: no kernel\n"), "{text}");
        let notice = Entry::notice(format_args!("the VM has stopped"));
        assert_eq!(notice.to_text(Some("web")), "web: the VM has stopped");
        let suppressed = Entry::new(Level::Warn, "bad queue".to_owned());
        assert_eq!(suppressed.to_text(Some("web")), "warn: web: bad queue");
    }

    #[test]
    fn a_notice_and_a_failure_cannot_control_the_terminal() {
        let notice = Entry::notice(format_args!("a\n{}", "\u{1b}[2J"));
        assert_eq!(notice.to_text(None), "a\n\\u001b[2J");
        let failure = Failure {
            code: ErrorCode::VmNotFound,
            detail: "\u{9b}2J".to_owned(),
            fix: None,
        };
        let text = Entry::failure(&failure).to_text(None);
        assert!(text.starts_with("error: \\u009b2J\n"), "{text}");
    }

    #[test]
    fn a_message_cannot_forge_a_line() {
        let (text, json) = formats("a\nerror: b\r\u{1b}[2J\u{9b}");
        assert_eq!(text, "warn: a\\nerror: b\\u000d\\u001b[2J\\u009b");
        assert_eq!(json["message"], "a\nerror: b\r\u{1b}[2J\u{9b}");
    }

    #[test]
    fn a_long_message_is_truncated() {
        assert_eq!(truncated(format_args!("ab{}d", "ėė"), 5), "abė");
        assert_eq!(truncated(format_args!("abc"), 3), "abc");
        let (text, _) = formats(&"a".repeat(1 << 20));
        assert_eq!(text.len(), "warn: ".len() + MAX_MESSAGE_LENGTH);
    }

    proptest! {
        #[test]
        fn any_message_is_one_line(message in any::<String>()) {
            let (text, _) = formats(&message);
            prop_assert!(!text.contains(char::is_control));
        }
    }
}
