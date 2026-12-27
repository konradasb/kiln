//! The documentation page of the codes, `docs/errors.md`.

use crate::ErrorCode;

/// The text of the page. Each code has a section, with the code as the heading, a title in bold on
/// a separate line, and an explanation.
pub(crate) const PAGE: &str = include_str!("../../../docs/errors.md");

/// The start of a section heading.
pub(crate) const HEADING: &str = "\n## ";

/// The markup around a title.
const BOLD: &str = "**";

/// The section of a code.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Section {
    /// A short description of the error.
    pub(crate) title: &'static str,
    /// The causes of the error, and how to fix it.
    pub(crate) explanation: &'static str,
}

/// Returns the section of a code. The tests check that every code has one. A missing section would
/// be empty.
pub(crate) fn section(code: ErrorCode) -> Section {
    let heading = code.to_string();
    PAGE.split(HEADING)
        .find_map(|section| parse(section.strip_prefix(&heading)?))
        .unwrap_or_default()
}

/// Parses the text after the heading of a section.
fn parse(section: &'static str) -> Option<Section> {
    let (title, explanation) = section.trim_start().strip_prefix(BOLD)?.split_once(BOLD)?;
    Some(Section {
        title,
        explanation: explanation.trim(),
    })
}
