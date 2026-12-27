//! Temporary files for tests.

use std::fs::File;
use std::io::Write;

/// Returns an unlinked file with this content.
pub(crate) fn file_with(content: &[u8]) -> File {
    let path = std::env::temp_dir().join(format!(
        "kiln-kernel-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let mut file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    std::fs::remove_file(path).unwrap();
    file.write_all(content).unwrap();
    file
}
