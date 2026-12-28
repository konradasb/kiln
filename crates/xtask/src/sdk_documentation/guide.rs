//! The code in the guide to the SDKs.
//!
//! A comment `<!-- guide: spec start -->` in the page is replaced, up to the next `<!-- end -->`,
//! by the parts `spec` and `start` of the program of each language.

use thiserror::Error;

use super::DocumentationError;

/// A language of the guide.
struct Language {
    /// The name on the page.
    name: &'static str,
    /// The name in a Markdown code block.
    code_block: &'static str,
    /// The program with the code, relative to the workspace root.
    program: &'static str,
    /// The start of a comment.
    comment: &'static str,
}

/// The languages, in the order of the page.
const LANGUAGES: [Language; 3] = [
    Language {
        name: "Python",
        code_block: "python",
        program: "sdk/python/labtests/guide.py",
        comment: "#",
    },
    Language {
        name: "Go",
        code_block: "go",
        program: "sdk/go/internal/labtests/guide_linux_test.go",
        comment: "//",
    },
    Language {
        name: "TypeScript",
        code_block: "ts",
        program: "sdk/typescript/labtests/guide.ts",
        comment: "//",
    },
];

/// The start of the line before generated code.
const START: &str = "<!-- guide: ";

/// The line after generated code.
const END: &str = "<!-- end -->";

/// The error of a page or a program with wrong markers.
#[derive(Debug, Error)]
pub(crate) enum GuideError {
    /// A program does not contain a part.
    #[error("{program} has no part between `guide: {part}` and `end`")]
    MissingPart {
        /// The program.
        program: &'static str,
        /// The name of the part.
        part: String,
    },
    /// The page has a start without an end.
    #[error("`{0}` has no `{END}`")]
    MissingEnd(String),
}

/// Returns the page with the current code. `read` returns the content of a program.
pub(super) fn fill(
    page: &str,
    read: impl Fn(&str) -> Result<String, DocumentationError>,
) -> Result<String, DocumentationError> {
    let mut filled = String::new();
    let mut lines = page.lines();
    while let Some(line) = lines.next() {
        filled.push_str(line);
        filled.push('\n');
        let Some(names) = line
            .strip_prefix(START)
            .and_then(|rest| rest.strip_suffix(" -->"))
        else {
            continue;
        };
        if !lines.any(|line| line == END) {
            return Err(GuideError::MissingEnd(line.to_owned()).into());
        }
        for language in &LANGUAGES {
            let program = read(language.program)?;
            filled.push_str(&language.example(&program, names)?);
        }
        filled.push_str(END);
        filled.push('\n');
    }
    Ok(filled)
}

impl Language {
    /// Returns the parts of a program as a section that the reader can open.
    fn example(&self, program: &str, names: &str) -> Result<String, GuideError> {
        let parts: Vec<_> = names
            .split_whitespace()
            .map(|name| self.part(program, name))
            .collect::<Result<_, _>>()?;
        let Self {
            name, code_block, ..
        } = self;
        let code = parts.join("\n\n");
        // The first language is open, so the page has code without a click.
        let state = if *name == LANGUAGES[0].name {
            " open"
        } else {
            ""
        };
        Ok(format!(
            "<details{state}><summary>{name}</summary>\n\n```{code_block}\n{code}\n```\n\n</details>\n"
        ))
    }

    /// Returns a part of a program without its indentation.
    fn part(&self, program: &str, name: &str) -> Result<String, GuideError> {
        let missing = || GuideError::MissingPart {
            program: self.program,
            part: name.to_owned(),
        };
        let start = format!("{} guide: {name}", self.comment);
        let end = format!("{} end", self.comment);
        let mut lines = program.lines().skip_while(|line| line.trim() != start);
        let marker = lines.next().ok_or_else(missing)?;
        let indentation = marker.strip_suffix(&start).unwrap_or_default();
        let mut code = Vec::new();
        for line in lines {
            if line.trim() == end {
                return Ok(code.join("\n"));
            }
            code.push(line.strip_prefix(indentation).unwrap_or(line));
        }
        Err(missing())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the same program for each language, with the comments of that language.
    fn program(name: &str) -> String {
        let is_python = name.starts_with("sdk/python");
        let comment = if is_python { "#" } else { "//" };
        format!(
            "setup\n    {comment} guide: one\n    first\n\n        second\n    {comment} end\nrest\n"
        )
    }

    #[test]
    fn the_code_replaces_the_previous_code() {
        let page = "Text\n<!-- guide: one -->\nold\n<!-- end -->\nMore\n";
        let filled = fill(page, |name| Ok(program(name))).unwrap();
        assert!(
            filled.starts_with(
                "Text\n<!-- guide: one -->\n<details open><summary>Python</summary>\n\n\
                 ```python\nfirst\n\n    second\n```\n\n</details>\n<details><summary>Go"
            ),
            "{filled}"
        );
        assert!(filled.ends_with("</details>\n<!-- end -->\nMore\n"));
        assert_eq!(fill(&filled, |name| Ok(program(name))).unwrap(), filled);
    }

    #[test]
    fn wrong_markers_are_errors() {
        let error = fill("<!-- guide: two -->\n<!-- end -->\n", |name| {
            Ok(program(name))
        })
        .unwrap_err();
        assert!(error.to_string().contains("guide: two"), "{error}");
        let error = fill("<!-- guide: one -->\n", |name| Ok(program(name))).unwrap_err();
        assert!(error.to_string().contains("has no"), "{error}");
    }
}
