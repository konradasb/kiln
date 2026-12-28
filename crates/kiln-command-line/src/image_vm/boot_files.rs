//! The kernel and the guest agent for VMs from container images. Both are part of a release of
//! Kiln.

use std::env;
use std::path::{Path, PathBuf};

use kiln_error_codes::ErrorCode;

use crate::failure::{Failure, host_failure};

/// A file of the release.
#[derive(Debug)]
struct ReleaseFile {
    /// The name of the file.
    name: &'static str,
    /// The environment variable that selects another file.
    variable: &'static str,
    /// The description for messages.
    description: &'static str,
}

/// The kernel.
const KERNEL: ReleaseFile = ReleaseFile {
    name: "vmlinux",
    variable: "KILN_KERNEL",
    description: "kernel",
};

/// The guest agent.
const AGENT: ReleaseFile = ReleaseFile {
    name: "kiln-agent",
    variable: "KILN_AGENT",
    description: "guest agent",
};

/// The directories that contain the files, relative to that of the program: the directory of an
/// unpacked archive, and those of packages.
const DIRECTORIES: [&str; 3] = [".", "../lib/kiln", "../share/kiln"];

/// The paths of the files.
#[derive(Debug)]
pub(crate) struct BootFiles {
    /// The kernel.
    pub(super) kernel: PathBuf,
    /// The guest agent.
    pub(super) agent: PathBuf,
}

impl BootFiles {
    /// Finds the files. `kernel` is the choice of the user, if there is one.
    pub(crate) fn find(kernel: Option<PathBuf>) -> Result<Self, Failure> {
        let program = env::current_exe().and_then(|path| path.canonicalize());
        let program = program.map_err(|error| host_failure("to find the program", &error))?;
        let directory = program.parent().unwrap_or(Path::new("/"));
        Ok(Self {
            kernel: kernel.map_or_else(|| KERNEL.find(directory), Ok)?,
            agent: AGENT.find(directory)?,
        })
    }
}

impl ReleaseFile {
    /// Returns the path of the file, for a program in this directory.
    fn find(&self, directory: &Path) -> Result<PathBuf, Failure> {
        let chosen = env::var_os(self.variable).filter(|path| !path.is_empty());
        if let Some(path) = chosen {
            let path = std::path::absolute(&path);
            return path.map_err(|error| host_failure("to determine a path", &error));
        }
        let candidates = DIRECTORIES.map(|place| directory.join(place).join(self.name));
        let found = candidates.into_iter().find(|path| path.is_file());
        // The path is part of the spec of the VM, which people read.
        let found = found.and_then(|path| path.canonicalize().ok());
        found.ok_or_else(|| self.absent(directory))
    }

    /// Returns the failure for a missing file.
    fn absent(&self, directory: &Path) -> Failure {
        let Self {
            name,
            variable,
            description,
        } = self;
        Failure {
            code: ErrorCode::BootFilesNotFound,
            detail: format!(
                "the {description} for VMs from container images, `{name}`, is not installed: it is \
                 neither in {} nor in a directory of a package",
                directory.display()
            ),
            fix: Some(format!(
                "copy `{name}` from the release of Kiln next to the program, or set `{variable}`"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_file_is_found_next_to_the_program_or_in_a_package() {
        let root = env::temp_dir().join(format!("kiln-boot-files-{}", std::process::id()));
        let programs = root.join("bin");
        let libraries = root.join("lib/kiln");
        fs::create_dir_all(&programs).unwrap();
        fs::create_dir_all(&libraries).unwrap();
        let file = ReleaseFile {
            name: "file",
            variable: "KILN_TEST_FILE",
            description: "file",
        };
        let failure = file.find(&programs).unwrap_err();
        assert_eq!(failure.code, ErrorCode::BootFilesNotFound);
        for directory in [libraries, programs.clone()] {
            let path = directory.canonicalize().unwrap().join("file");
            fs::write(&path, "").unwrap();
            assert_eq!(file.find(&programs).unwrap(), path);
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
