//! Files with a VM spec, or with a part of one.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use kiln_error_codes::ErrorCode;
use kiln_spec::VmSpec;

use crate::failure::Failure;

/// The maximum size of a file in bytes. The API has the same limit for the body of a request.
const MAX_SIZE: u64 = 1 << 20;

/// Reads the text of a file.
///
/// # Errors
///
/// Fails if the file cannot be read, is larger than 1 MiB, or is not UTF-8. Without the limit, a
/// device file or a sparse file could exhaust the memory of the host.
pub(crate) fn read_text(file: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut input = File::open(file)?.take(MAX_SIZE);
    input.read_to_end(&mut bytes)?;
    if input.into_inner().read(&mut [0])? != 0 {
        return Err(io::Error::other("the file is larger than 1 MiB"));
    }
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Reads a spec from a file. Relative paths in the spec refer to the directory of the file.
pub(crate) fn read(file: &Path) -> Result<VmSpec, Failure> {
    let text = read_text(file).map_err(|error| Failure {
        code: ErrorCode::SpecNotRead,
        detail: format!("cannot read {}: {error}", file.display()),
        fix: None,
    })?;
    let is_json = file
        .extension()
        .is_some_and(|extension| extension == "json");
    let spec = if is_json {
        VmSpec::from_json(&text)
    } else {
        VmSpec::from_toml(&text)
    };
    // An option can cause the same errors, so the message names the file.
    let mut spec = spec.map_err(|error| Failure::from(error).about(&file.to_string_lossy()))?;
    if let Some(directory) = file.parent() {
        spec.resolve_paths(directory);
    }
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use std::{env, fs, process};

    use super::*;

    #[test]
    fn an_error_names_the_file_and_is_one_line() {
        let path = env::temp_dir().join(format!("kiln-spec-error-{}.toml", process::id()));
        for (text, problem) in [
            ("boot.kernal = 'vmlinux'", "unknown field `boot.kernal`"),
            (
                "name = 'web'\nboot = {",
                "invalid syntax: unclosed inline table, expected `}` at line 2 column 9",
            ),
        ] {
            fs::write(&path, text).unwrap();
            let error = read(&path).unwrap_err();
            assert_eq!(error.detail, format!("{}: {problem}", path.display()));
        }
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_size_of_a_file_is_limited() {
        let path = env::temp_dir().join(format!("kiln-spec-size-{}", process::id()));
        let largest = usize::try_from(MAX_SIZE).unwrap();
        fs::write(&path, " ".repeat(largest)).unwrap();
        assert_eq!(read_text(&path).unwrap().len(), largest);
        fs::write(&path, " ".repeat(largest + 1)).unwrap();
        let error = read_text(&path).unwrap_err();
        assert_eq!(error.to_string(), "the file is larger than 1 MiB");
        fs::remove_file(&path).unwrap();
        let error = read(Path::new("/dev/zero")).unwrap_err();
        assert_eq!(error.code, ErrorCode::SpecNotRead);
    }
}
