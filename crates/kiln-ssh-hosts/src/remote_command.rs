//! The command line for the shell of a host.
//!
//! `ssh` passes a single text to the login shell of the user on the host, so each argument is
//! quoted for this shell.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

/// The script that starts Kiln with its arguments. The exit code for a missing program is that of a
/// shell, and `kiln` itself uses it only for a program in a guest.
const SCRIPT: &str = "command -v kiln >/dev/null 2>&1 || { \
     echo \"error: Kiln is not installed on this host, or its directory is not in the PATH of \
     commands over SSH\" >&2; exit 127; }; exec kiln \"$@\"";

/// Returns the command line that runs `kiln` with these arguments. The login shell can be any shell
/// with the quotes of `sh`, because only `sh` interprets the script.
pub(crate) fn command_line(arguments: impl IntoIterator<Item = impl AsRef<OsStr>>) -> OsString {
    let mut line = b"sh -c ".to_vec();
    append_quoted(&mut line, SCRIPT.as_bytes());
    // The name of the script in its own error messages.
    line.extend(b" kiln");
    for argument in arguments {
        line.push(b' ');
        append_quoted(&mut line, argument.as_ref().as_bytes());
    }
    OsString::from_vec(line)
}

/// Appends a word that a shell reads as this text.
///
/// The words contain no `\` within quotes: `fish` interprets it there, and other shells do not.
fn append_quoted(line: &mut Vec<u8>, text: &[u8]) {
    let is_plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"_./:@+,-".contains(byte);
    if !text.is_empty() && text.iter().all(is_plain) {
        line.extend(text);
        return;
    }
    line.push(b'\'');
    for &byte in text {
        if matches!(byte, b'\'' | b'\\') {
            line.extend([b'\'', b'\\', byte, b'\'']);
        } else {
            line.push(byte);
        }
    }
    line.push(b'\'');
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::process::{self, Command};
    use std::{env, fs};

    use proptest::prelude::*;

    use super::*;

    /// Returns the arguments that `kiln` receives from the shell, as the text of `printf`.
    fn received(arguments: &[OsString]) -> Vec<Vec<u8>> {
        let mut line = b"printf '%s\\0' x".to_vec();
        for argument in arguments {
            line.push(b' ');
            append_quoted(&mut line, argument.as_bytes());
        }
        let shell = Command::new("sh")
            .arg("-c")
            .arg(OsString::from_vec(line))
            .output();
        let output = shell.unwrap().stdout;
        let mut words: Vec<_> = output
            .split(|byte| *byte == 0)
            .map(<[u8]>::to_vec)
            .collect();
        assert_eq!(words.pop(), Some(Vec::new()));
        words.split_off(1)
    }

    #[test]
    fn hostile_arguments_remain_arguments() {
        let arguments = [
            "",
            "web; touch /tmp/x",
            "$(id)",
            "`id`",
            "'; id; '",
            "\\'; id; \\'",
            "a\\",
            "\"$HOME\"",
            "~",
            "*",
            "!!",
            "a\nid",
            "-oProxyCommand=id",
            "=ls",
            "{a,b}",
        ]
        .map(OsString::from);
        let expected: Vec<_> = arguments
            .iter()
            .map(|text| text.as_bytes().to_vec())
            .collect();
        assert_eq!(received(&arguments), expected);
    }

    #[test]
    fn a_missing_program_is_reported() {
        // The computer can have Kiln in the directory of `sh`.
        let name = format!("kiln-ssh-hosts-shell-{}", process::id());
        let directory = env::temp_dir().join(name);
        fs::create_dir_all(&directory).unwrap();
        symlink("/bin/sh", directory.join("sh")).unwrap();
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(command_line(["ps"]))
            .env("PATH", &directory)
            .output();
        fs::remove_dir_all(&directory).unwrap();
        let output = output.unwrap();
        assert_eq!(output.status.code(), Some(127));
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("not installed"), "{message}");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn any_argument_arrives_unchanged(
            text in proptest::collection::vec(1_u8..=255, 0..40),
        ) {
            let argument = OsString::from_vec(text.clone());
            prop_assert_eq!(received(&[argument]), [text]);
        }

        #[test]
        fn quotes_contain_no_backslash(text in "[a'\\\\ ]{0,12}") {
            let mut line = Vec::new();
            append_quoted(&mut line, text.as_bytes());
            let mut is_quoted = false;
            let mut bytes = line.iter();
            while let Some(byte) = bytes.next() {
                match byte {
                    b'\'' => is_quoted = !is_quoted,
                    b'\\' => {
                        prop_assert!(!is_quoted);
                        bytes.next();
                    }
                    _ => {}
                }
            }
            prop_assert!(!is_quoted);
        }
    }
}
