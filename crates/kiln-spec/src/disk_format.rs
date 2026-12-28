//! Checks of disks whose image is not raw.

use crate::error::Step;
use crate::{DiskFormat, DiskSpec, PassedPath, SpecError};

impl DiskSpec {
    /// Checks that Kiln supports the other fields for the image format.
    pub(crate) fn check_format(&self) -> Result<(), SpecError> {
        if self.format == DiskFormat::Raw {
            if self.referenced_files.is_empty() {
                return Ok(());
            }
            let problem = "a `raw` image does not refer to other files; set the `format` of the \
                           image";
            return Err(SpecError::invalid(problem).within_field("referenced_files"));
        }
        if self.server.is_some() {
            let problem = "an image from a disk server is always `raw`";
            return Err(SpecError::invalid(problem).within_field("format"));
        }
        if !self.read_only && !self.has_overlay() {
            let problem = "the guest can write only to a `raw` image; add an `overlay` or a \
                           `temporary_overlay`, set `read_only`, or convert the image with `kiln \
                           disk convert`";
            return Err(SpecError::invalid(problem).within_field("format"));
        }
        let mut referenced = self.referenced_files.iter();
        if let Some(position) = referenced.position(|path| PassedPath::parse(path).is_some()) {
            let problem = "the image selects these files by name, so a file descriptor cannot \
                           replace the path";
            let error = SpecError::invalid(problem).within(Step::Entry(position));
            return Err(error.within_field("referenced_files"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::VmSpec;

    use super::*;

    /// Returns the disk with these fields, or the error.
    fn disk(fields: &str) -> Result<DiskSpec, SpecError> {
        let toml = format!("boot.kernel = 'vmlinux'\ndisks = [{{ path = 'a', {fields} }}]");
        let mut spec = VmSpec::from_toml(&toml)?;
        spec.name_devices();
        spec.validate()?;
        Ok(spec.disks.remove(0))
    }

    #[test]
    fn a_qcow2_image_is_never_written() {
        for access in [
            "read_only = true",
            "overlay = 'b'",
            "temporary_overlay = '/tmp'",
        ] {
            let spec = disk(&format!("format = 'qcow2', {access}")).unwrap();
            assert_eq!(spec.format, DiskFormat::Qcow2);
        }
        let error = disk("format = 'qcow2'").unwrap_err();
        assert_eq!(error.pointer(), "/disks/0/format");
        for remedy in ["`overlay`", "`read_only`", "`kiln disk convert`"] {
            assert!(error.to_string().contains(remedy), "{error}");
        }
    }

    #[test]
    fn referenced_files_are_paths_of_images_that_are_not_raw() {
        let files = "read_only = true, referenced_files = ['base.img', 'x/middle.qcow2']";
        let spec = disk(&format!("format = 'qcow2', {files}")).unwrap();
        let expected = ["base.img", "x/middle.qcow2"].map(PathBuf::from);
        assert_eq!(spec.referenced_files, expected);
        for (fields, pointer) in [
            (files.to_owned(), "referenced_files"),
            (
                "format = 'qcow2', overlay = 'o', referenced_files = ['b', '/dev/fd/7']".to_owned(),
                "referenced_files/1",
            ),
            (
                "format = 'qcow2', read_only = true, server.image = 'b'".to_owned(),
                "format",
            ),
        ] {
            let error = disk(&fields).unwrap_err();
            assert_eq!(error.pointer(), format!("/disks/0/{pointer}"));
        }
    }
}
