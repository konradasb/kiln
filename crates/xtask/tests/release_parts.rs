//! Checks that `release/check-parts.sh` refuses the parts of a release if a file is missing, or is
//! for another architecture.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::fs;
use std::path::Path;
use std::process::Command;

use kiln_test_files::TestDirectory;

/// Returns a file with these bytes at an offset, after the start of the file.
fn file(start: &[u8], offset: usize, bytes: &[u8]) -> Vec<u8> {
    let mut content = start.to_vec();
    content.resize(offset, 0);
    content.extend(bytes);
    content.resize(64, 0);
    content
}

/// Returns the start of an ELF file for an architecture.
fn elf(architecture: u8) -> Vec<u8> {
    file(b"\x7fELF", 18, &[architecture, 0])
}

/// Creates the parts of a complete release.
fn parts() -> TestDirectory {
    let parts = TestDirectory::new("release-parts");
    for (directory, architecture) in [("x86_64", 0x3e), ("aarch64", 0xb7)] {
        fs::create_dir(parts.join(directory)).unwrap();
        for program in ["kiln", "kiln-agent", "vmlinux"] {
            fs::write(parts.join(directory).join(program), elf(architecture)).unwrap();
        }
        fs::write(parts.join(directory).join("config"), "CONFIG_KVM=y\n").unwrap();
    }
    let kernel = file(b"MZ", 56, b"ARM\x64");
    fs::write(parts.join("aarch64/vmlinux"), kernel).unwrap();
    fs::create_dir(parts.join("macos-aarch64")).unwrap();
    let program = file(b"\xcf\xfa\xed\xfe\x0c\0\0\x01", 8, &[]);
    fs::write(parts.join("macos-aarch64/kiln"), program).unwrap();
    for text in ["LICENSE", "NOTICE"] {
        fs::write(parts.join(text), "text\n").unwrap();
    }
    parts
}

/// Runs the script, and returns the error, which is empty after a success.
fn check(parts: &Path) -> String {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../release/check-parts.sh");
    let output = Command::new("bash")
        .arg(script)
        .arg(parts)
        .output()
        .unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.success(), error.is_empty(), "{error}");
    error
}

#[test]
fn complete_parts_are_accepted() {
    let parts = parts();
    assert_eq!(check(&parts), "");
    // A test of one architecture has no other parts.
    fs::remove_dir_all(parts.join("macos-aarch64")).unwrap();
    fs::remove_dir_all(parts.join("aarch64")).unwrap();
    assert_eq!(check(&parts), "");
}

#[test]
fn a_missing_file_is_refused() {
    for file in ["LICENSE", "x86_64/config", "aarch64/vmlinux"] {
        let parts = parts();
        fs::remove_file(parts.join(file)).unwrap();
        assert_eq!(check(&parts), format!("{file} is missing or empty\n"));
    }
}

#[test]
fn a_file_for_another_architecture_is_refused() {
    for (file, source, error) in [
        ("aarch64/kiln", "x86_64/kiln", "a file for aarch64"),
        ("aarch64/kiln-agent", "x86_64/kiln", "a file for aarch64"),
        (
            "aarch64/vmlinux",
            "x86_64/vmlinux",
            "a kernel image for aarch64",
        ),
        (
            "x86_64/kiln-agent",
            "aarch64/kiln-agent",
            "a file for x86-64",
        ),
        ("x86_64/vmlinux", "aarch64/vmlinux", "an ELF file"),
        (
            "macos-aarch64/kiln",
            "aarch64/kiln",
            "a program for macOS on aarch64",
        ),
    ] {
        let parts = parts();
        fs::copy(parts.join(source), parts.join(file)).unwrap();
        assert_eq!(check(&parts), format!("{file} is not {error}\n"));
    }
}
