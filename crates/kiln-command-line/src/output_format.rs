//! The output formats of commands that print documents of the API.

use std::io::{self, Write};

use clap::ValueEnum;
use serde::Serialize;

use crate::terminal_text::escape;

/// The output formats.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum Format {
    /// A table.
    Table,
    /// The JSON document of the API.
    Json,
}

/// Writes a document of the API.
pub(crate) fn write_document(output: &mut dyn Write, document: &impl Serialize) -> io::Result<()> {
    // The document can be from a process that a guest has compromised.
    writeln!(
        output,
        "{}",
        escape(&serde_json::to_string_pretty(document)?)
    )
}

/// Writes the rows of a table with aligned columns. The first row contains the titles.
#[cfg(target_os = "linux")]
pub(crate) fn write_rows<const COLUMNS: usize>(
    output: &mut dyn Write,
    rows: &[[String; COLUMNS]],
) -> io::Result<()> {
    let mut widths = [0; COLUMNS];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = cell.len().max(*width);
        }
    }
    for row in rows {
        let cells = row.iter().zip(widths);
        let cells: Vec<_> = cells
            .map(|(cell, width)| format!("{cell:width$}"))
            .collect();
        writeln!(output, "{}", cells.join("  ").trim_end())?;
    }
    Ok(())
}
