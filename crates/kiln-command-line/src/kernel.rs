//! `kiln kernel`: operations on the files of guest kernels.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use kiln_compressed_kernel::{DecodeError, find};
use kiln_error_codes::ErrorCode;
use kiln_units::ByteSize;

use crate::Error;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;

/// The maximum size of a decompressed kernel, which this process keeps in memory. A small file can
/// otherwise describe an output of any size. The kernels of distributions have less than 100 MB.
const MAX_SIZE: ByteSize = ByteSize::from_gib(1);

/// The arguments of `kiln kernel`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln kernel decompress vmlinuz Image")]
pub(crate) struct Kernels {
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands of `kiln kernel`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Decompress an aarch64 kernel once, so that it boots faster.
    Decompress(Decompress),
}

/// The arguments of `kiln kernel decompress`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln kernel decompress vmlinuz Image

Most distributions compress their kernels for aarch64. Kiln decompresses such a kernel at each boot.
This command does it once, and writes the kernel in the uncompressed format `Image`. The file can be
compressed with gzip or Zstandard, also as an EFI program (EFI zboot) or in a unified kernel image.
Only the kernel of a unified kernel image is written, without its initramfs and command line.

If the kernel is not compressed, the command copies it, so a script needs no check of its own. Other
files are an error, such as a kernel for x86-64: a `bzImage` decompresses itself in the guest.

The command works on hosts of any architecture. If it fails or Ctrl-C interrupts it, no new file
remains.")]
struct Decompress {
    /// Kernel to decompress. The command does not change it.
    kernel: PathBuf,
    /// File for the decompressed kernel. It must not exist.
    output: PathBuf,
}

impl Kernels {
    /// Runs the subcommand.
    pub(crate) fn run(&self) -> Result<(), Error> {
        match &self.command {
            Command::Decompress(decompress) => Ok(decompress.run()?),
        }
    }
}

impl Decompress {
    /// Decompresses the kernel. The new file is created only once the whole kernel is valid.
    fn run(&self) -> Result<(), Failure> {
        let image = self.read()?;
        let signals = DeferredSignals::block()?;
        let written = write_new(&self.output, &image, || signals.are_absent());
        written.map_err(|error| Failure {
            code: ErrorCode::FilesNotCopied,
            detail: format!("cannot write {}: {error}", self.output.display()),
            fix: (error.kind() == io::ErrorKind::AlreadyExists)
                .then(|| "specify a new file, or remove the existing one".to_owned()),
        })
    }

    /// Returns the decompressed kernel.
    fn read(&self) -> Result<Vec<u8>, Failure> {
        let failure = |code, reason: &dyn std::fmt::Display| Failure {
            code,
            detail: format!("kernel {}: {reason}", self.kernel.display()),
            fix: None,
        };
        let file =
            File::open(&self.kernel).map_err(|error| failure(ErrorCode::KernelNotRead, &error))?;
        let undecodable = |error: DecodeError| {
            let code = match error {
                DecodeError::Read { .. } => ErrorCode::KernelNotRead,
                _ => ErrorCode::KernelNotSupported,
            };
            failure(code, &error)
        };
        let kernel = find(&file).map_err(undecodable)?.ok_or_else(|| {
            let reason = "the file is not an aarch64 kernel";
            failure(ErrorCode::KernelNotSupported, &reason)
        })?;
        kernel.to_image(MAX_SIZE).map_err(undecodable)
    }
}

/// Writes a new file, which is durable when this function returns. Fails if the file exists, or
/// once `is_wanted` returns false. No new file remains after a failure.
fn write_new(path: &Path, content: &[u8], is_wanted: impl Fn() -> bool) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    let written = file.write_all(content).and_then(|()| file.sync_all());
    let written = written.and_then(|()| {
        if is_wanted() {
            Ok(())
        } else {
            Err(io::ErrorKind::Interrupted.into())
        }
    });
    written.inspect_err(|_| {
        // The file was created above, and the first error is the more important one.
        let _ = fs::remove_file(path);
    })
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use kiln_compressed_kernel::files::{gzip, unified_kernel_image, zboot, zstandard};

    use super::*;

    /// A directory that is removed at the end of the test.
    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> Self {
            let path = env::temp_dir().join(format!("kiln-kernel-{name}-{}", process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        /// Decompresses a file with this content to the file `Image`.
        fn decompress(&self, content: &[u8]) -> Result<(), Failure> {
            let kernel = self.0.join("vmlinuz");
            fs::write(&kernel, content).unwrap();
            let output = self.image();
            Decompress { kernel, output }.run()
        }

        fn image(&self) -> PathBuf {
            self.0.join("Image")
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Returns an uncompressed kernel.
    fn image() -> Vec<u8> {
        let mut image: Vec<u8> = (0..=250).cycle().take(300 << 10).collect();
        image[..2].copy_from_slice(b"MZ");
        image[56..60].copy_from_slice(b"ARM\x64");
        image
    }

    #[test]
    fn each_format_becomes_the_same_image() {
        let directory = Directory::new("formats");
        let image = image();
        for content in [
            image.clone(),
            gzip(&image),
            zboot("gzip", &gzip(&image)),
            unified_kernel_image(&image),
            unified_kernel_image(&zboot("zstd", &zstandard(&image))),
        ] {
            directory.decompress(&content).unwrap();
            assert!(fs::read(directory.image()).unwrap() == image);
            fs::remove_file(directory.image()).unwrap();
        }
    }

    #[test]
    fn an_existing_file_is_not_replaced() {
        let directory = Directory::new("existing");
        fs::write(directory.image(), "existing").unwrap();
        let failure = directory.decompress(&gzip(&image())).unwrap_err();
        assert_eq!(failure.code, ErrorCode::FilesNotCopied, "{failure}");
        assert!(failure.fix.is_some(), "{failure}");
        assert_eq!(fs::read(directory.image()).unwrap(), b"existing");
    }

    #[test]
    fn an_unusable_file_is_rejected_without_a_new_file() {
        let directory = Directory::new("unusable");
        let compressed = gzip(&image());
        for (content, expected) in [
            (b"\x7fELF".repeat(100), "not an aarch64 kernel"),
            (gzip(&[1; 100]), "not an aarch64 kernel"),
            (zboot("lzma", &[0; 100]), "compressed with lzma"),
            (compressed[..1000].to_vec(), "incomplete"),
        ] {
            let failure = directory.decompress(&content).unwrap_err();
            assert_eq!(failure.code, ErrorCode::KernelNotSupported, "{failure}");
            assert!(failure.detail.contains(expected), "{failure}");
            assert!(!directory.image().exists(), "{failure}");
        }
    }

    #[test]
    fn a_missing_kernel_is_an_error() {
        let directory = Directory::new("missing");
        let decompress = Decompress {
            kernel: directory.0.join("vmlinuz"),
            output: directory.image(),
        };
        let failure = decompress.run().unwrap_err();
        assert_eq!(failure.code, ErrorCode::KernelNotRead, "{failure}");
    }

    #[test]
    fn an_interrupted_command_leaves_no_file() {
        let directory = Directory::new("interrupted");
        let error = write_new(&directory.image(), b"kernel", || false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(!directory.image().exists());
    }
}
