//! Temporary files for tests.

use std::path::{Path, PathBuf};
use std::{env, fs, process};

/// The path of a file that does not exist yet. The file is removed on drop, even if the test fails,
/// because it is in the RAM of the lab host.
pub(crate) struct ScratchFile(PathBuf);

impl ScratchFile {
    /// Returns a path with this name, which must be unique among all tests.
    pub(crate) fn new(name: &str) -> Self {
        Self(env::temp_dir().join(format!("kiln-{name}-{}", process::id())))
    }

    /// Returns such a path on persistent storage.
    #[cfg(target_os = "linux")]
    pub(crate) fn on_storage(name: &str) -> Self {
        Self(Path::new("/var/tmp").join(format!("kiln-{name}-{}", process::id())))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
