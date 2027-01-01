//! Errors of a spec, with the location of the field, the cause and the fix.

use std::borrow::Cow;
use std::error::Error;
use std::fmt::{self, Display, Formatter};

use kiln_error_codes::ErrorCode;
use serde::de::{self, Expected, Unexpected};
use serde_json::json;

use crate::VmSpec;

/// The minimum similarity of two names, from 0 to 1, for a suggestion.
const ALIKE: f64 = 0.8;

/// An error in a spec.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpecError {
    /// The location of the field, from the innermost to the outermost step.
    path: Vec<Step>,
    /// The cause.
    problem: Problem,
}

/// A step in the location of a field.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Step {
    /// The field with this name.
    Field(Cow<'static, str>),
    /// The entry at this position of a list.
    Entry(usize),
}

/// The cause of an error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Problem {
    /// The document is not valid TOML or JSON.
    Syntax {
        /// The message of the parser.
        message: String,
    },
    /// The field does not exist.
    UnknownField {
        /// The most similar name, if one is sufficiently similar.
        nearest: Option<&'static str>,
        /// The valid names.
        known: &'static [&'static str],
    },
    /// A required field is missing.
    MissingField,
    /// The value of the field is invalid.
    InvalidValue {
        /// The reason.
        message: String,
    },
}

impl SpecError {
    /// Returns an error for the complete document.
    pub(crate) fn new(problem: Problem) -> Self {
        let path = Vec::new();
        Self { path, problem }
    }

    /// Returns an error for an invalid value.
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        let message = message.into();
        Self::new(Problem::InvalidValue { message })
    }

    /// Prepends a step to the location of the error.
    pub(crate) fn within(mut self, step: Step) -> Self {
        self.path.push(step);
        self
    }

    /// Prepends the name of a field to the location of the error.
    pub(crate) fn within_field(self, name: &str) -> Self {
        self.within(Step::Field(name.to_owned().into()))
    }

    /// Returns the code of the error.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self.problem {
            Problem::Syntax { .. } => ErrorCode::InvalidSpecSyntax,
            Problem::UnknownField { .. } => ErrorCode::UnknownField,
            Problem::MissingField => ErrorCode::MissingField,
            Problem::InvalidValue { .. } => ErrorCode::InvalidValue,
        }
    }

    /// Returns the location of the field as a JSON Pointer (RFC 6901). The pointer is empty for the
    /// complete document.
    #[must_use]
    pub fn pointer(&self) -> String {
        pointer_to(self.path.iter().rev())
    }

    /// Returns a suggestion, unless the message already implies the fix.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match &self.problem {
            Problem::UnknownField { .. } if let Some(fix) = self.fix_for_wrong_table() => Some(fix),
            Problem::UnknownField {
                nearest: Some(name),
                ..
            } => Some(format!("use `{name}`")),
            Problem::UnknownField { known, .. } if !known.is_empty() => {
                Some(format!("valid fields are {}", quoted(known)))
            }
            _ => None,
        }
    }

    /// Returns the fix for a field of the spec itself that is in one of its tables. In TOML, this
    /// happens to each field after a table header.
    fn fix_for_wrong_table(&self) -> Option<String> {
        let [Step::Field(name), Step::Field(table)] = self.path.as_slice() else {
            return None;
        };
        // The error for an unknown field contains the names of all fields of the spec.
        let Err(Self {
            problem: Problem::UnknownField { known, .. },
            ..
        }) = VmSpec::from_value(json!({ "": null }))
        else {
            return None;
        };
        known.contains(&name.as_ref()).then(|| {
            format!(
                "move `{name}` out of `{table}`; in TOML, write it before the first table header"
            )
        })
    }

    /// Returns the location of the field in the notation of the documentation, such as
    /// `disks[0].path`.
    fn field(&self) -> String {
        let mut field = String::new();
        for step in self.path.iter().rev() {
            match step {
                Step::Field(name) if field.is_empty() => field.push_str(name),
                Step::Field(name) => {
                    field.push('.');
                    field.push_str(name);
                }
                Step::Entry(position) => field.extend(["[", &position.to_string(), "]"]),
            }
        }
        field
    }
}

impl Display for SpecError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let field = self.field();
        match &self.problem {
            Problem::Syntax { message } => write!(formatter, "invalid syntax: {message}"),
            Problem::UnknownField { .. } => write!(formatter, "unknown field `{field}`"),
            Problem::MissingField => write!(formatter, "`{field}` is missing"),
            Problem::InvalidValue { message } if field.is_empty() => formatter.write_str(message),
            Problem::InvalidValue { message } => write!(formatter, "`{field}`: {message}"),
        }
    }
}

impl Error for SpecError {}

/// Errors that serde detects during the deserialization of a spec.
impl de::Error for SpecError {
    fn custom<T: Display>(message: T) -> Self {
        Self::invalid(message.to_string())
    }

    fn invalid_type(actual: Unexpected<'_>, expected: &dyn Expected) -> Self {
        let expected = expected.to_string();
        let expected = name_of_expected(&expected);
        let actual = name_of_actual(actual);
        Self::invalid(format!("expected {expected}, found {actual}"))
    }

    fn invalid_value(actual: Unexpected<'_>, expected: &dyn Expected) -> Self {
        Self::invalid_type(actual, expected)
    }

    fn unknown_variant(variant: &str, known: &'static [&'static str]) -> Self {
        Self::invalid(format!("`{variant}` is not one of {}", quoted(known)))
    }

    /// The reader adds the name of the field, as for all errors.
    fn unknown_field(field: &str, known: &'static [&'static str]) -> Self {
        let nearest = nearest(field, known.iter().copied());
        Self::new(Problem::UnknownField { nearest, known })
    }

    fn missing_field(field: &'static str) -> Self {
        Self::new(Problem::MissingField).within_field(field)
    }

    fn duplicate_field(field: &'static str) -> Self {
        Self::invalid("duplicate field").within_field(field)
    }
}

/// Returns the JSON Pointer to a location, from the outermost to the innermost step.
pub(crate) fn pointer_to<'steps>(steps: impl IntoIterator<Item = &'steps Step>) -> String {
    let steps = steps.into_iter();
    steps
        .map(|step| match step {
            Step::Field(name) => format!("/{}", pointer_step(name)),
            Step::Entry(position) => format!("/{position}"),
        })
        .collect()
}

/// Escapes the name of a field for use in a JSON Pointer.
#[must_use]
pub fn pointer_step(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

/// Returns the most similar known name, if one is sufficiently similar.
pub(crate) fn nearest(
    name: &str,
    known: impl IntoIterator<Item = &'static str>,
) -> Option<&'static str> {
    // `readonly`, `read-only` and `readOnly` all match `read_only`.
    let plain = |name: &str| name.replace(['_', '-'], "").to_lowercase();
    let name = plain(name);
    known
        .into_iter()
        .map(|known| (strsim::jaro_winkler(&name, &plain(known)), known))
        .filter(|(likeness, _)| *likeness >= ALIKE)
        .max_by(|(one, _), (other, _)| one.total_cmp(other))
        .map(|(_, known)| known)
}

/// Returns the description of an actual value without Rust terms.
fn name_of_actual(actual: Unexpected<'_>) -> String {
    match actual {
        Unexpected::Str(text) => format!("the string {text:?}"),
        Unexpected::Unsigned(number) => format!("the number {number}"),
        Unexpected::Signed(number) => format!("the number {number}"),
        Unexpected::Float(number) => format!("the number {number}"),
        Unexpected::Bool(value) => value.to_string(),
        Unexpected::Seq => "a list".to_owned(),
        Unexpected::Map => "a table".to_owned(),
        Unexpected::Unit => "null".to_owned(),
        other => other.to_string(),
    }
}

/// Returns the description of an expected type without Rust terms.
fn name_of_expected(expected: &str) -> &str {
    match expected {
        "u32" => "an integer from 0 to 4294967295",
        "a nonzero u32" => "an integer from 1 to 4294967295",
        "a nonzero u64" => "an integer greater than 0",
        "a boolean" => "true or false",
        "a sequence" => "a list",
        "path string" => "a path",
        "a map" => "a table",
        _ if expected.starts_with("struct ") => "a table",
        _ => expected,
    }
}

/// Returns a list of names in code font.
fn quoted(names: &[&str]) -> String {
    let names: Vec<_> = names.iter().map(|name| format!("`{name}`")).collect();
    names.join(", ")
}
