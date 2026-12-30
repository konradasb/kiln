//! Integration tests of `kiln disk` with images that are not raw.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::{env, process};

use kiln_image_formats::writer::{Cluster, Qcow2Settings, Qcow2Writer, vmdk_descriptor};
use kiln_lab_files::{kiln_program, run_program};
use serde_json::{Value, json};

/// The size of a cluster.
const CLUSTER: usize = 1 << 16;

/// A directory with a qcow2 image on a raw backing file. It is removed at the end of the test.
struct Images(PathBuf);

impl Images {
    /// Creates the images. The disk has three clusters: one in the image, one with zeros, and one
    /// in the backing file.
    fn new(name: &str) -> Self {
        let directory = env::temp_dir().join(format!("kiln-{name}-{}", process::id()));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("base.img"), vec![b'b'; 3 * CLUSTER]).unwrap();
        let image = File::create(directory.join("top.qcow2")).unwrap();
        let settings = Qcow2Settings {
            size: 3 << 16,
            backing: Some(("/elsewhere/base.img".to_owned(), "raw".to_owned())),
            ..Qcow2Settings::default()
        };
        let mut writer = Qcow2Writer::new(&image, None, settings);
        let content = vec![b'a'; CLUSTER];
        writer.write(0, Cluster::Compressed(&content)).unwrap();
        writer.write(1, Cluster::Zeros).unwrap();
        writer.finish().unwrap();
        Self(directory)
    }

    /// Runs `kiln disk` in the directory.
    fn kiln_disk(&self, arguments: &[&str]) -> Output {
        let mut command = Command::new(kiln_program());
        command.arg("disk").args(arguments).current_dir(&self.0);
        command.stdin(Stdio::null());
        run_program(&mut command).unwrap()
    }
}

impl Drop for Images {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn an_image_is_converted_to_a_new_raw_image() {
    let images = Images::new("convert");
    let raw = images.0.join("disk.img");
    let convert = ["convert", "top.qcow2", "disk.img", "--from", "qcow2"];
    let refused = images.kiln_disk(&convert);
    let errors = String::from_utf8(refused.stderr).unwrap();
    assert!(!refused.status.success(), "{errors}");
    assert!(errors.contains("/elsewhere/base.img"), "{errors}");
    assert!(errors.contains("KILN-E0425"), "{errors}");
    assert!(!raw.exists());

    let convert = [&convert[..], &["--referenced-file", "base.img"]].concat();
    let converted = images.kiln_disk(&convert);
    let errors = String::from_utf8(converted.stderr).unwrap();
    assert!(converted.status.success(), "{errors}");
    let parts = [b'a', 0, b'b'].map(|byte| vec![byte; CLUSTER]);
    assert!(fs::read(&raw).unwrap() == parts.concat());
    // An existing file is not overwritten.
    fs::write(&raw, "precious").unwrap();
    assert!(!images.kiln_disk(&convert).status.success());
    assert_eq!(fs::read(&raw).unwrap(), b"precious");
}

#[test]
#[ignore = "needs a lab host"]
fn a_vmdk_image_with_two_extents_is_converted() {
    let images = Images::new("extents");
    let lines = ["RW 2 FLAT \"first.vmdk\" 1", "RW 1 FLAT \"second.vmdk\" 0"];
    let descriptor = vmdk_descriptor("twoGbMaxExtentFlat", &lines.map(str::to_owned));
    fs::write(images.0.join("disk.vmdk"), descriptor).unwrap();
    fs::write(
        images.0.join("first.vmdk"),
        [[b'x'; 512], [b'a'; 512], [b'b'; 512]].concat(),
    )
    .unwrap();
    fs::write(images.0.join("second.vmdk"), [b'c'; 512]).unwrap();
    let mut convert = vec!["convert", "disk.vmdk", "disk.img", "--from", "vmdk"];
    for extent in ["first.vmdk", "second.vmdk"] {
        assert!(!images.kiln_disk(&convert).status.success());
        convert.extend(["--referenced-file", extent]);
    }
    let converted = images.kiln_disk(&convert);
    let errors = String::from_utf8(converted.stderr).unwrap();
    assert!(converted.status.success(), "{errors}");
    let expected = [[b'a'; 512], [b'b'; 512], [b'c'; 512]].concat();
    assert!(fs::read(images.0.join("disk.img")).unwrap() == expected);
}

#[test]
#[ignore = "needs a lab host"]
fn the_properties_of_an_image_are_printed() {
    let images = Images::new("inspect");
    let expected = json!({
        "format": "qcow2",
        "size": "192KiB",
        "cluster_size": "64KiB",
        "referenced_files": ["/elsewhere/base.img"],
    });
    for arguments in [
        &["inspect", "top.qcow2"][..],
        &["inspect", "--format", "qcow2", "top.qcow2"],
    ] {
        let output = images.kiln_disk(arguments);
        let properties: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(properties, expected);
    }
    let refused = images.kiln_disk(&["inspect", "base.img"]);
    let errors = String::from_utf8(refused.stderr).unwrap();
    assert!(errors.contains("has none of the formats"), "{errors}");
}
