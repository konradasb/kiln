//! `kiln man-pages`: writes a manual page for every command.
//!
//! The command is only useful for packagers, so the help does not list it.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::{Args, Command, CommandFactory};
use clap_mangen::Man;
use clap_mangen::roff::{Roff, roman};

use crate::Arguments;

/// The arguments of `kiln man-pages`.
#[derive(Debug, Args)]
#[command(after_help = "Example:\n  kiln man-pages /usr/share/man/man1")]
pub(crate) struct ManPages {
    /// Output directory. Kiln creates it if necessary.
    directory: PathBuf,
}

impl ManPages {
    /// Writes one file for each command.
    pub(crate) fn run(&self) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        for (name, page) in pages()? {
            fs::write(self.directory.join(name), page)?;
        }
        Ok(())
    }
}

/// Returns the file name and the text of each page.
fn pages() -> io::Result<Vec<(String, Vec<u8>)>> {
    // `kiln help run` and similar commands need no page.
    let mut command = Arguments::command().disable_help_subcommand(true);
    command.build();
    let mut pages = Vec::new();
    let mut commands = vec![command];
    while let Some(command) = commands.pop() {
        let (examples, notes) = split_help(&command);
        let subcommands = command.get_subcommands();
        commands.extend(
            subcommands
                .filter(|command| !command.is_hide_set())
                .cloned(),
        );
        let has_subcommands = command.has_subcommands();
        let title = command.get_display_name().unwrap_or("kiln").to_uppercase();
        let page = Man::new(command);
        // The third field is the date. It is empty, so that the pages are reproducible. The
        // generator would omit the field instead, and thereby shift the others.
        let version = env!("CARGO_PKG_VERSION");
        let mut text = format!(".TH \"{title}\" 1 \"\" \"Kiln {version}\" \"Kiln\"\n").into_bytes();
        page.render_name_section(&mut text)?;
        page.render_synopsis_section(&mut text)?;
        page.render_description_section(&mut text)?;
        page.render_options_section(&mut text)?;
        if has_subcommands {
            page.render_subcommands_section(&mut text)?;
        }
        write_examples(&mut text, &examples)?;
        write_notes(&mut text, &notes)?;
        pages.push((page.get_filename(), text));
    }
    Ok(pages)
}

/// Returns the examples at the end of a command's help, and the text after them.
///
/// The help of every command contains a heading for the examples, the examples, and optionally an
/// empty line with further paragraphs. A test checks this format.
pub(crate) fn split_help(command: &Command) -> (String, String) {
    let help = command.get_after_help().map(ToString::to_string);
    let help = help.unwrap_or_default();
    let (examples, notes) = help.split_once("\n\n").unwrap_or((&help, ""));
    let (_, examples) = examples.split_once('\n').unwrap_or_default();
    (examples.to_owned(), notes.to_owned())
}

/// Writes examples line by line, without filling.
fn write_examples(page: &mut dyn Write, examples: &str) -> io::Result<()> {
    let mut section = Roff::new();
    section.control("SH", ["EXAMPLES"]).control("nf", []);
    for line in examples.lines() {
        section.text([roman(line.strip_prefix("  ").unwrap_or(line))]);
    }
    section.control("fi", []);
    section.to_writer(page)
}

/// Writes paragraphs.
fn write_notes(page: &mut dyn Write, notes: &str) -> io::Result<()> {
    if notes.is_empty() {
        return Ok(());
    }
    let mut section = Roff::new();
    section.control("SH", ["NOTES"]);
    for (index, paragraph) in notes.split("\n\n").enumerate() {
        if index > 0 {
            section.control("PP", []);
        }
        // The lines of lists and examples stay separate. Those of other paragraphs are filled.
        let is_list = |line: &str| line.starts_with([' ', '-']);
        let has_lines = paragraph.lines().any(is_list);
        if has_lines {
            section.control("nf", []);
        }
        section.text([roman(paragraph)]);
        if has_lines {
            section.control("fi", []);
        }
    }
    section.to_writer(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_a_page() {
        let pages = pages().unwrap();
        for name in ["kiln.1", "kiln-explain.1", "kiln-config-validate.1"] {
            let (_, page) = pages.iter().find(|(other, _)| other == name).unwrap();
            let page = String::from_utf8_lossy(page);
            for section in ["NAME", "SYNOPSIS", "DESCRIPTION", "OPTIONS", "EXAMPLES"] {
                assert!(page.contains(&format!(".SH {section}\n")), "{page}");
            }
        }
        assert!(!pages.iter().any(|(name, _)| name.contains("man-pages")));
    }

    #[test]
    fn only_lists_keep_their_lines() {
        let mut page = Vec::new();
        write_notes(&mut page, "One\ntwo.\n\n- three\n- four").unwrap();
        let page = String::from_utf8(page).unwrap();
        let expected = ".SH NOTES\nOne\ntwo.\n.PP\n.nf\n\\- three\n\\- four\n.fi\n";
        assert!(page.ends_with(expected), "{page}");
    }
}
