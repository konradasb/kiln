//! A comparison with images that `qemu-img` has written. The tests do nothing on a host without
//! this program.

use std::path::PathBuf;
use std::process::Command;

use super::*;

/// A directory that is removed at the end of the test.
struct Directory(PathBuf);

impl Directory {
    /// Returns nothing if the host does not have `qemu-img`.
    fn new(name: &str) -> Option<Self> {
        let version = Command::new("qemu-img").arg("--version").output();
        if version.is_err() {
            println!("skipped, because `qemu-img` is not installed");
            return None;
        }
        let path = env::temp_dir().join(format!("kiln-{name}-{}", process::id()));
        fs::create_dir(&path).unwrap();
        Some(Self(path))
    }

    /// Runs `qemu-img` in the directory. `arguments` are separated by spaces.
    fn qemu_img(&self, arguments: &str) {
        let mut command = Command::new("qemu-img");
        let command = command.args(arguments.split(' ')).current_dir(&self.0);
        let output = command.output().unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{arguments}: {errors}");
    }

    fn open(&self, name: &str) -> File {
        File::open(self.0.join(name)).unwrap()
    }

    /// Checks that an image has the content of the raw file `expected`.
    fn check(&self, format: ImageFormat, image: &str, referenced: &[&str], expected: &str) {
        let files: Vec<_> = referenced.iter().map(|name| self.open(name)).collect();
        let referenced: Vec<_> = referenced.iter().copied().zip(&files).collect();
        let content = content_of(format, &self.open(image), &referenced);
        let expected = fs::read(self.0.join(expected)).unwrap();
        assert!(content == expected, "{image}");
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes a raw file with data, compressible data and holes.
fn write_disk(directory: &Directory, name: &str, seed: u64, size: usize) {
    let mut content = vec![0; size];
    for (number, piece) in (0..).zip(content.chunks_mut(100 * 1024)) {
        if !(seed + number).is_multiple_of(3) {
            let length = piece.len();
            piece.copy_from_slice(&pattern(seed + number, length));
        }
    }
    fs::write(directory.0.join(name), content).unwrap();
}

#[test]
fn qcow2_images_of_qemu_are_read() {
    let Some(directory) = Directory::new("qcow2") else {
        return;
    };
    write_disk(&directory, "disk", 7, 5 << 20 | 3 << 9);
    for options in [
        "compat=0.10",
        "compat=1.1",
        "cluster_size=512",
        "cluster_size=2M",
        "cluster_size=4k,preallocation=metadata",
        "extended_l2=on",
        "extended_l2=on,cluster_size=16k",
        "preallocation=full",
        "lazy_refcounts=on,refcount_bits=1",
    ] {
        directory.qemu_img(&format!("convert -O qcow2 -o {options} disk image"));
        directory.check(ImageFormat::Qcow2, "image", &[], "disk");
    }
    for options in [
        "compat=0.10",
        "compression_type=zstd",
        "cluster_size=512",
        "cluster_size=2M",
        "cluster_size=2M,compression_type=zstd",
        "cluster_size=4k,compression_type=zstd",
    ] {
        directory.qemu_img(&format!("convert -c -O qcow2 -o {options} disk image"));
        directory.check(ImageFormat::Qcow2, "image", &[], "disk");
    }
    directory.qemu_img("convert -O qcow2 -o data_file=data,data_file_raw=on disk image");
    directory.check(ImageFormat::Qcow2, "image", &["data"], "disk");
}

#[test]
fn vhd_images_of_qemu_are_read() {
    let Some(directory) = Directory::new("vhd") else {
        return;
    };
    write_disk(&directory, "disk", 7, 5 << 20 | 3 << 9);
    for options in ["subformat=fixed", "subformat=dynamic"] {
        // Without `force_size`, QEMU rounds the size up to a number of cylinders.
        directory.qemu_img(&format!(
            "convert -O vpc -o {options},force_size=on disk image"
        ));
        directory.check(ImageFormat::Vhd, "image", &[], "disk");
    }
}

#[test]
fn vhdx_images_of_qemu_are_read() {
    let Some(directory) = Directory::new("vhdx") else {
        return;
    };
    write_disk(&directory, "disk", 7, 35 << 20);
    for options in [
        "subformat=dynamic",
        "subformat=fixed",
        "block_size=1M",
        "block_size=1M,block_state_zero=off",
        "log_size=2M",
    ] {
        directory.qemu_img(&format!("convert -O vhdx -o {options} disk image"));
        directory.check(ImageFormat::Vhdx, "image", &[], "disk");
    }
}

#[test]
fn vmdk_images_of_qemu_are_read() {
    let Some(directory) = Directory::new("vmdk") else {
        return;
    };
    write_disk(&directory, "disk", 7, 5 << 20 | 3 << 9);
    for (kind, referenced) in [
        ("monolithicSparse", &[][..]),
        ("monolithicSparse,zeroed_grain=on", &[]),
        ("streamOptimized", &[]),
        ("monolithicFlat", &["image-flat.vmdk"]),
        ("twoGbMaxExtentSparse", &["image-s001.vmdk"]),
        ("twoGbMaxExtentFlat", &["image-f001.vmdk"]),
    ] {
        directory.qemu_img(&format!(
            "convert -O vmdk -o subformat={kind} disk image.vmdk"
        ));
        directory.check(ImageFormat::Vmdk, "image.vmdk", referenced, "disk");
    }
}

#[test]
fn qcow2_chains_of_qemu_are_read() {
    let Some(directory) = Directory::new("chain") else {
        return;
    };
    write_disk(&directory, "base", 1, 3 << 20);
    write_disk(&directory, "second", 2, 4 << 20);
    write_disk(&directory, "third", 3, 4 << 20);
    directory.qemu_img("convert -c -O qcow2 -B base -F raw -o cluster_size=4k second middle");
    // The images with a backing file contain only the differences.
    directory.qemu_img("convert -O qcow2 -B middle -F qcow2 -o extended_l2=on third top");
    directory.check(ImageFormat::Qcow2, "middle", &["base"], "second");
    directory.check(ImageFormat::Qcow2, "top", &["base", "middle"], "third");
    directory.qemu_img("snapshot -c saved top");
    directory.check(ImageFormat::Qcow2, "top", &["base", "middle"], "third");
}
