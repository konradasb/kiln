//! `kiln explain`: the explanation of error codes.

use std::io::{self, Write};

use clap::Args;
use kiln_error_codes::ErrorCode;

/// The arguments of `kiln explain`.
#[derive(Debug, Args)]
#[command(after_help = "Examples:
  kiln explain KILN-E0101
  kiln explain e0101
  kiln explain              # lists all codes")]
pub(crate) struct Explain {
    /// Error code. Without it, the command lists all codes.
    #[arg(value_parser = parse_code)]
    code: Option<ErrorCode>,
}

/// Parses an error code. The message of clap already contains the invalid text.
fn parse_code(text: &str) -> Result<ErrorCode, &'static str> {
    text.parse()
        .map_err(|_| "`kiln explain` without a code lists all codes")
}

impl Explain {
    /// Prints the explanation of a code, or the list of all codes.
    pub(crate) fn run(&self, output: &mut dyn Write) -> io::Result<()> {
        if let Some(code) = self.code {
            writeln!(output, "{code}: {}\n", code.title())?;
            writeln!(output, "{}\n", code.explanation())?;
            return writeln!(output, "{}", code.url());
        }
        for code in ErrorCode::ALL {
            writeln!(output, "{code}  {}", code.title())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::Arguments;

    fn output(code: Option<ErrorCode>) -> String {
        let mut output = Vec::new();
        Explain { code }.run(&mut output).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn the_explanation_contains_the_fix_and_the_url() {
        let output = output(Some(ErrorCode::KvmNotAllowed));
        assert!(output.starts_with("KILN-E0101: Permission to use KVM denied\n\n"));
        assert!(output.contains("sudo usermod -aG kvm $USER"));
        assert!(output.ends_with("errors.md#kiln-e0101\n"));
    }

    #[test]
    fn the_error_for_an_unknown_code_refers_to_the_list() {
        let error = Arguments::try_parse_from(["kiln", "explain", "KILN-E9999"]).unwrap_err();
        let error = error.to_string();
        assert_eq!(error.matches("KILN-E9999").count(), 1, "{error}");
        assert!(error.contains("lists all codes"), "{error}");
    }

    #[test]
    fn the_list_has_one_line_for_each_code() {
        assert_eq!(output(None).lines().count(), ErrorCode::ALL.len());
    }
}
