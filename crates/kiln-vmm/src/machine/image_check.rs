//! Checks that the images of a VM exist, before the VM itself does.
//!
//! The destination of a migration needs this check. The source still uses the images, so they can
//! be neither locked nor opened as usual, but a missing one should be reported before the transfer
//! of the memory and not after it.

use std::path::Path;

use kiln_image::ImageError;
use kiln_spec::{DiskSpec, PassedPath, VmSpec};
use rustix::fs::{Access, access};

use super::MachineError;
use super::disk_files::page_cache_of;
use super::passed_files::{PassedFiles, Use};
use super::pmem_files::error_of_pmem;
use super::virtio_devices::{error_of_disk, error_of_overlay};

/// Checks that this process has access to the images, referenced files, overlays and layers of all
/// disks and pmem devices. The overlay of a disk for which `copies_overlay_of` returns `true` does
/// not exist yet.
///
/// # Errors
///
/// Fails for the first file that does not exist or does not allow the necessary access.
pub(crate) fn check_images(
    spec: &VmSpec,
    passed: &PassedFiles,
    copies_overlay_of: impl Fn(&DiskSpec) -> bool,
) -> Result<(), MachineError> {
    spec.disks
        .iter()
        .try_for_each(|disk| check_disk(disk, passed, copies_overlay_of(disk)))?;
    spec.pmem.iter().try_for_each(|image| {
        let checked = check(&image.path, use_of(image.read_only), passed);
        checked.map_err(|error| error_of_pmem(image, error.into()))
    })
}

/// Checks the files of a disk.
fn check_disk(
    disk: &DiskSpec,
    passed: &PassedFiles,
    copies_overlay: bool,
) -> Result<(), MachineError> {
    // The path of a served disk is that of a socket, which must be writable for a connection.
    let is_read_only = disk.server.is_none() && (disk.read_only || disk.has_overlay());
    let image = check(&disk.path, use_of(is_read_only), passed);
    image.map_err(|error| error_of_disk(disk, error.into()))?;
    for path in &disk.referenced_files {
        let checked = check(path, Use::Read, passed);
        checked.map_err(|error| error_of_disk(disk, error.into()))?;
    }
    if let Some(overlay) = disk.overlay.as_ref().filter(|_| !copies_overlay) {
        let checked = check(overlay, Use::Write, passed);
        checked.map_err(|error| error_of_overlay(disk, error.into()))?;
    }
    disk.layers.iter().try_for_each(|path| {
        let checked = if let Some((server, _)) = disk.served_layer(path) {
            check(&server.socket, Use::Write, passed)
        } else if PassedPath::parse(path).is_some() {
            // This also opens a file in a passed directory.
            passed.layer(path, page_cache_of(disk)).map(drop)
        } else {
            check(path, Use::Read, passed)
        };
        checked.map_err(|error| error_of_overlay(disk, error.into()))
    })
}

/// Returns the use of an image with this setting.
fn use_of(is_read_only: bool) -> Use {
    if is_read_only { Use::Read } else { Use::Write }
}

/// Checks one file. It is not opened, because the open of a FIFO can block.
fn check(path: &Path, purpose: Use, passed: &PassedFiles) -> Result<(), ImageError> {
    let passed = passed.find_for(path, purpose);
    if passed.map_err(ImageError::Open)?.is_some() {
        return Ok(());
    }
    let mode = match purpose {
        Use::Read => Access::READ_OK,
        Use::Write => Access::READ_OK | Access::WRITE_OK,
    };
    access(path, mode).map_err(|error| ImageError::Open(error.into()))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Returns the path of a file that exists.
    fn this_program() -> String {
        std::env::current_exe()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned()
    }

    /// Returns whether the check of a VM with these devices fails.
    fn fails(devices: Value) -> bool {
        let spec: VmSpec = serde_json::from_value(devices).unwrap();
        check_images(&spec, &PassedFiles::default(), |_| false).is_err()
    }

    #[test]
    fn every_kind_of_image_is_checked() {
        let (present, missing) = (this_program(), "/missing");
        assert!(!fails(json!({
            "disks": [
                { "path": present, "read_only": true },
                { "path": present, "layers": [present], "temporary_overlay": "/tmp" },
            ],
            "pmem": [{ "path": present, "read_only": true }],
        })));
        for disk in [
            json!({ "path": missing }),
            json!({ "path": missing, "temporary_overlay": "/tmp" }),
            json!({ "path": present, "read_only": true, "format": "qcow2", "referenced_files": [missing] }),
            json!({ "path": missing, "server": { "image": "web" } }),
            json!({ "path": present, "overlay": missing }),
            json!({ "path": present, "layers": [missing], "temporary_overlay": "/tmp" }),
        ] {
            assert!(fails(json!({ "disks": [disk] })), "{disk}");
        }
        let served = |socket| {
            fails(json!({ "disks": [{
                "path": present,
                "layers": [format!("{socket}/first")],
                "layer_server": { "socket": socket },
                "temporary_overlay": "/tmp",
            }] }))
        };
        assert!(!served("/dev/null"));
        assert!(served(missing));
        assert!(fails(json!({ "pmem": [{ "path": missing }] })));
    }

    /// The transfer of the memory would otherwise precede the error.
    #[test]
    fn a_passed_image_must_allow_the_writes_of_the_guest() {
        let image = std::fs::File::open(this_program()).unwrap();
        let passed = PassedFiles::from_iter([(7, image.into())]);
        for (is_read_only, is_valid) in [(true, true), (false, false)] {
            let disk = json!({ "path": "/dev/fd/7", "read_only": is_read_only });
            let spec = serde_json::from_value(json!({ "disks": [disk] })).unwrap();
            let checked = check_images(&spec, &passed, |_| false);
            assert_eq!(checked.is_ok(), is_valid, "{checked:?}");
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_passed_image_needs_no_path() {
        let image = std::fs::File::open(this_program()).unwrap();
        let passed = PassedFiles::from_iter([(7, image.into())]);
        let spec = json!({ "disks": [{ "path": "/dev/fd/7", "read_only": true }] });
        let spec: VmSpec = serde_json::from_value(spec).unwrap();
        let check = |spec: &VmSpec, passed: &PassedFiles| check_images(spec, passed, |_| false);
        check(&spec, &passed).unwrap();
        check(&spec, &PassedFiles::default()).unwrap_err();
        let layered = |layer| {
            let disk = json!({ "path": this_program(), "overlay": "/dev/null", "layers": [layer] });
            serde_json::from_value(json!({ "disks": [disk] })).unwrap()
        };
        let directory = std::fs::File::open("/proc/self").unwrap();
        let passed = PassedFiles::from_iter([(7, directory.into())]);
        check(&layered("/dev/fd/7/comm"), &passed).unwrap();
        check(&layered("/dev/fd/7/missing"), &passed).unwrap_err();
    }

    #[test]
    fn a_copied_overlay_is_not_checked() {
        let passed = PassedFiles::default();
        let spec = |path: &str| -> VmSpec {
            let disk = json!({ "path": path, "overlay": "/missing" });
            serde_json::from_value(json!({ "disks": [disk] })).unwrap()
        };
        check_images(&spec(&this_program()), &passed, |_| false).unwrap_err();
        check_images(&spec(&this_program()), &passed, |_| true).unwrap();
        // The destination still needs the base.
        check_images(&spec("/also-missing"), &passed, |_| true).unwrap_err();
    }
}
