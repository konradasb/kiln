//! Files with snapshot streams: standard input and output, pipes and regular files.

use std::fs::File;
use std::io::{self, ErrorKind, IsTerminal};
use std::os::fd::AsFd;
use std::path::Path;

use kiln_error_codes::ErrorCode;

use crate::failure::Failure;

/// The argument for standard input or output.
pub(crate) const STANDARD_STREAM: &str = "-";

/// The fix for a snapshot that does not exist.
const SPECIFY_SNAPSHOT: &str =
    "specify the directory or the file that `kiln snapshot create` wrote";

/// The capacity of a pipe with a snapshot stream. It is the default limit for users without
/// privileges.
#[cfg(target_os = "linux")]
const PIPE_CAPACITY: usize = 1 << 20;

/// Enlarges a pipe, so that the processes at its ends wait for each other less often. Has no effect
/// on other files, or if the host refuses it.
pub(super) fn enlarge_pipe(file: impl AsFd) {
    #[cfg(target_os = "linux")]
    let _ = rustix::pipe::fcntl_setpipe_size(file, PIPE_CAPACITY);
    // macOS enlarges a pipe itself.
    #[cfg(not(target_os = "linux"))]
    let _ = file;
}

/// Opens a stream in a file, or standard input.
pub(super) fn open_stream(path: &Path) -> Result<File, Failure> {
    if path != Path::new(STANDARD_STREAM) {
        return File::open(path).map_err(|error| not_opened(path, &error));
    }
    let input = io::stdin();
    if input.is_terminal() {
        return Err(Failure {
            code: ErrorCode::InvalidValue,
            detail: "a snapshot stream cannot be read from a terminal".to_owned(),
            fix: Some("redirect standard input from a file or a pipe".to_owned()),
        });
    }
    let input = input.as_fd().try_clone_to_owned();
    input
        .map(File::from)
        .map_err(|error| not_opened(path, &error))
}

/// Returns the failure for a file that cannot be opened.
pub(super) fn not_opened(path: &Path, error: &io::Error) -> Failure {
    Failure {
        code: ErrorCode::SnapshotNotRead,
        detail: format!("cannot open {}: {error}", path.display()),
        fix: (error.kind() == ErrorKind::NotFound).then(|| SPECIFY_SNAPSHOT.to_owned()),
    }
}

/// Returns the failure for a file that contains no valid stream. Standard input needs no name.
pub(super) fn about_stream(error: impl Into<Failure>, path: &Path) -> Failure {
    let failure = error.into();
    if path == Path::new(STANDARD_STREAM) {
        return failure;
    }
    failure.about(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use kiln_snapshot::StreamError;
    use kiln_test_files::TestDirectory;

    use super::*;
    use crate::snapshot::SnapshotSource;

    #[test]
    fn errors_name_the_file_and_what_kiln_expects() {
        let files = TestDirectory::new("no-snapshot");
        let missing = files.join("missing");
        let failure = SnapshotSource::open(&missing).unwrap_err();
        assert!(failure.detail.contains(&*missing.to_string_lossy()));
        assert_eq!(failure.fix.as_deref(), Some(SPECIFY_SNAPSHOT));

        let text = files.join("text");
        fs::write(&text, "text\n").unwrap();
        let failure = SnapshotSource::open(&text).unwrap().contents().unwrap_err();
        let start = format!("{}: the input is not a snapshot stream", text.display());
        assert!(failure.detail.starts_with(&start), "{}", failure.detail);

        let error = StreamError::NotAStream("text".to_owned());
        let failure = about_stream(error, Path::new(STANDARD_STREAM));
        assert!(failure.detail.starts_with("the input"));
    }
}
