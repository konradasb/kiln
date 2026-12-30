//! Waits for programs with one time limit, so that a test of a broken program fails instead of
//! hanging. A test that hangs also prevents the other tests of its binary.

use std::io::{self, ErrorKind, Read};
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

/// The time limit for a program, and for each read from one. The slowest program waits for a guest
/// that prints 75 kB. This takes 17 s with nested virtualization, and several times as long during
/// other tests. The limit is shorter than that of a test binary in
/// `lab/test-scripts/run-tests.sh`.
pub(crate) const LIMIT: Duration = Duration::from_secs(180);

/// The time between two checks whether a program has exited.
const INTERVAL: Duration = Duration::from_millis(5);

/// A program that is killed on drop, so that it does not outlive a failed test.
#[derive(Debug)]
pub struct RunningProgram(Child);

impl RunningProgram {
    /// Starts a program.
    ///
    /// # Errors
    ///
    /// Fails if the program cannot be started.
    pub fn start(command: &mut Command) -> io::Result<Self> {
        command.spawn().map(Self)
    }
}

impl Deref for RunningProgram {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.0
    }
}

impl DerefMut for RunningProgram {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for RunningProgram {
    fn drop(&mut self) {
        // The program has already exited, unless the test failed.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs a program, and returns its output. The caller selects the standard input.
///
/// # Errors
///
/// Fails if the program cannot be started, or for the reasons of [`output_of`].
pub fn run_program(command: &mut Command) -> io::Result<Output> {
    let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
    output_of(command.spawn()?)
}

/// Waits until a program exits, and returns its status. Closes its standard input first.
///
/// # Errors
///
/// Fails if the program does not exit within the time limit, and kills it in this case.
pub fn end_of(program: &mut Child) -> io::Result<ExitStatus> {
    end_before(program, Instant::now() + LIMIT)
}

/// Waits until a program exits, and returns the remaining data from its pipes. Closes its standard
/// input first.
///
/// # Errors
///
/// Fails if the program does not exit within the time limit, and kills it in this case. Fails too
/// if another process keeps a pipe open for longer.
pub fn output_of(program: Child) -> io::Result<Output> {
    output_before(program, Instant::now() + LIMIT)
}

/// Implements [`end_of`] with any deadline.
fn end_before(program: &mut Child, deadline: Instant) -> io::Result<ExitStatus> {
    drop(program.stdin.take());
    loop {
        if let Some(status) = program.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            program.kill()?;
            program.wait()?;
            return Err(too_late("the program did not exit in time"));
        }
        thread::sleep(INTERVAL);
    }
}

/// Implements [`output_of`] with any deadline.
fn output_before(mut program: Child, deadline: Instant) -> io::Result<Output> {
    let output = program.stdout.take().map(read_all);
    let error = program.stderr.take().map(read_all);
    let status = end_before(&mut program, deadline)?;
    Ok(Output {
        status,
        stdout: contents_before(output, deadline)?,
        stderr: contents_before(error, deadline)?,
    })
}

/// Reads a pipe in another thread, because a program blocks while one of its pipes is full.
fn read_all(mut pipe: impl Read + Send + 'static) -> Receiver<io::Result<Vec<u8>>> {
    let (sender, receiver) = channel();
    thread::spawn(move || {
        let mut contents = Vec::new();
        let result = pipe.read_to_end(&mut contents);
        // The receiver no longer exists after the deadline.
        let _ = sender.send(result.map(|_| contents));
    });
    receiver
}

/// Returns the contents of a pipe, or nothing if the program had no such pipe.
fn contents_before(
    contents: Option<Receiver<io::Result<Vec<u8>>>>,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    let Some(contents) = contents else {
        return Ok(Vec::new());
    };
    // The reader may still need a moment for the last data of a program that exited in time.
    let remaining = deadline.saturating_duration_since(Instant::now());
    let received = contents.recv_timeout(remaining.max(Duration::from_secs(1)));
    received.map_err(|_| too_late("another process keeps the output of the program open"))?
}

/// Returns the error for an exceeded time limit.
fn too_late(problem: &str) -> io::Error {
    io::Error::new(ErrorKind::TimedOut, problem)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a shell with this script and pipes for its output.
    fn shell(script: &str) -> Child {
        let mut command = Command::new("sh");
        let command = command.args(["-c", script]).stdin(Stdio::piped());
        let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.spawn().unwrap()
    }

    /// Returns a deadline that a program without an end exceeds soon.
    fn soon() -> Instant {
        Instant::now() + Duration::from_millis(100)
    }

    #[test]
    fn a_program_that_does_not_exit_is_killed() {
        let mut endless = shell("exec sleep 1000");
        let error = end_before(&mut endless, soon()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(!endless.try_wait().unwrap().unwrap().success());
        let error = output_before(shell("exec sleep 1000"), soon()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn a_program_ends_with_its_test() {
        let (mut reader, writer) = io::pipe().unwrap();
        let mut command = Command::new("sleep");
        let program = RunningProgram::start(command.arg("1000").stdout(writer)).unwrap();
        // The program has the last copy of the writing end.
        drop(command);
        drop(program);
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn the_output_can_exceed_the_size_of_a_pipe() {
        let script = "cat; head -c 300000 /dev/zero; head -c 300000 /dev/zero >&2; exit 3";
        let output = output_of(shell(script)).unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(
            (output.stdout.len(), output.stderr.len()),
            (300_000, 300_000)
        );
    }

    #[test]
    fn a_descendant_with_the_output_does_not_block_the_test() {
        // The descendant ends by itself, because nothing else would end it.
        let error = output_before(shell("sleep 5 & exit 0"), soon()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }
}
