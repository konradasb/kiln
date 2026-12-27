//! The command protocol between the test host and the guest.
//!
//! The host sends one shell command per line. The guest runs it, and returns its standard output
//! and error, followed by the line `exit <code>`. The word `ping` returns `exit 0` without starting
//! a process, for measurements of restore times.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

/// The maximum length of a command, in bytes.
const COMMAND_LIMIT: u64 = 64 * 1024;

/// The code for a command that was terminated by a signal, or could not be started.
const NO_EXIT_CODE: i32 = -1;

/// Serves the commands of a connection until the host closes it.
pub(crate) fn serve(input: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut input = BufReader::new(input);
    let mut line = String::new();
    loop {
        line.clear();
        if input.by_ref().take(COMMAND_LIMIT).read_line(&mut line)? == 0 {
            return Ok(());
        }
        let code = match line.trim_end() {
            "ping" => 0,
            command => run(command, &mut output)?,
        };
        writeln!(output, "exit {code}")?;
        output.flush()?;
    }
}

/// Runs a shell command, copies its output to `output`, and returns its exit code.
fn run(command: &str, output: &mut impl Write) -> io::Result<i32> {
    let (mut reader, writer) = io::pipe()?;
    let child = Command::new("/bin/sh")
        .args(["-c", command])
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            writeln!(output, "cannot start the shell: {error}")?;
            return Ok(NO_EXIT_CODE);
        }
    };
    io::copy(&mut reader, output)?;
    // The exit code must be on a separate line, even if the output does not end with a line feed.
    writeln!(output)?;
    Ok(child.wait()?.code().unwrap_or(NO_EXIT_CODE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(request: &str) -> String {
        let mut output = Vec::new();
        serve(request.as_bytes(), &mut output).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn ping_is_answered_without_output() {
        assert_eq!(reply("ping\n"), "exit 0\n");
    }

    #[test]
    fn output_and_errors_come_before_the_exit_code() {
        assert_eq!(
            reply("echo out; echo err >&2; exit 3\n"),
            "out\nerr\n\nexit 3\n"
        );
    }

    #[test]
    fn a_connection_serves_commands_in_order() {
        assert_eq!(
            reply("echo one\nping\nfalse\n"),
            "one\n\nexit 0\nexit 0\n\nexit 1\n"
        );
    }

    #[test]
    fn a_command_ended_by_a_signal_has_no_exit_code() {
        assert_eq!(reply("kill -9 $$\n"), "\nexit -1\n");
    }
}
