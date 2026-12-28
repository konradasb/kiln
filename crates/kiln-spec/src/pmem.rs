//! Image files that the guest accesses as memory (virtio-pmem).

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Step;
use crate::{HostUse, RateLimitSpec, SpecError, VmSpec};

/// The maximum number of pmem devices.
const MAX_DEVICES: usize = 8;

/// An image file or block device that the guest accesses as persistent memory, without a copy in
/// its own page cache if it mounts the file system with `dax`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PmemSpec {
    /// The ID of the device. The default is `pmem0` for the first device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The path of the raw image or block device. If it is writable, its size must be a multiple of
    /// 2 MiB.
    #[schemars(extend("x-kiln-host-resource" = [HostUse::READ_FILE, HostUse::WRITE_FILE]))]
    pub path: PathBuf,
    /// Whether the guest can only read. Any number of VMs can then use the same image, and share
    /// its pages in the memory of the host. A writable image belongs to one VM.
    #[serde(default)]
    pub read_only: bool,
    /// The rate limit for syncs of the image: only `operations` and `operations_burst`. Reads and
    /// writes cannot be limited, because the guest accesses the memory directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
}

/// The changed host side of a pmem device.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PmemOverrides {
    /// The path of the image or block device. Its size and contents must be the same as at the time
    /// of the snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// The rate limit for syncs of the image. An empty limit removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimitSpec>,
}

impl PmemOverrides {
    /// Applies the overrides to a device.
    pub(crate) fn apply_to(&self, device: &mut PmemSpec) {
        if let Some(path) = &self.path {
            device.path.clone_from(path);
        }
        if self.rate_limit.is_some() {
            device.rate_limit = self.rate_limit;
        }
    }
}

impl PmemSpec {
    /// Checks the rate limit.
    ///
    /// # Errors
    ///
    /// Fails if a rate is zero, or if the bandwidth is limited.
    pub fn check_rate_limit(&self) -> Result<(), SpecError> {
        let Some(limit) = &self.rate_limit else {
            return Ok(());
        };
        if limit.bandwidth.is_some() {
            let problem = "only `operations` applies to a pmem device, because Kiln does not see \
                           the reads and writes of the guest";
            return Err(SpecError::invalid(problem).within_field("bandwidth"));
        }
        limit.check()
    }
}

impl VmSpec {
    /// Checks the pmem devices. Their IDs are checked with those of the other devices.
    pub(crate) fn check_pmem(&self) -> Result<(), SpecError> {
        if self.pmem.len() > MAX_DEVICES {
            let problem = format!("a VM can have at most {MAX_DEVICES} pmem devices");
            return Err(SpecError::invalid(problem).within_field("pmem"));
        }
        for (position, device) in self.pmem.iter().enumerate() {
            let checked = device.check_rate_limit();
            let checked = checked.map_err(|error| error.within_field("rate_limit"));
            let checked = checked.and_then(|()| {
                if device.read_only || !self.lifecycle.forkable {
                    return Ok(());
                }
                let problem = "a child would write to the same image as its parent; set \
                               `read_only`, or remove `lifecycle.forkable`";
                Err(SpecError::invalid(problem).within_field("read_only"))
            });
            checked.map_err(|error| {
                let entry = error.within(Step::Entry(position));
                entry.within_field("pmem")
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;
    use serde_json::{Value, json};

    use super::*;

    /// Returns the validated spec of a VM with these additional fields.
    fn check(fields: &Value) -> Result<VmSpec, SpecError> {
        let mut document = json!({ "boot": { "kernel": "/vmlinux" } });
        let fields = fields.as_object().unwrap().clone();
        document.as_object_mut().unwrap().extend(fields);
        let mut spec = VmSpec::from_value(document)?;
        spec.name_devices();
        spec.validate()?;
        Ok(spec)
    }

    #[test]
    fn the_first_device_contains_the_root_filesystem_of_a_vm_without_disks() {
        let writable = json!({ "path": "/a" });
        let read_only = json!({ "path": "/b", "read_only": true });
        for (devices, root) in [
            ([&writable, &read_only], "root=/dev/pmem0 rw"),
            ([&read_only, &writable], "root=/dev/pmem0 ro"),
        ] {
            let spec = check(&json!({ "pmem": devices })).unwrap();
            assert_eq!(spec.pmem[1].id.as_deref(), Some("pmem1"));
            let arguments = spec.kernel_arguments();
            assert!(arguments.ends_with(root), "{arguments}");
            let disks = json!([{ "path": "/c" }]);
            let spec = check(&json!({ "pmem": devices, "disks": disks })).unwrap();
            assert!(spec.kernel_arguments().ends_with("root=/dev/vda rw"));
        }
    }

    #[test]
    fn an_invalid_device_is_refused() {
        for (fields, pointer) in [
            (json!({ "id": "a/b" }), "id"),
            (
                json!({ "rate_limit": { "bandwidth": "1MiB" } }),
                "rate_limit/bandwidth",
            ),
            (
                json!({ "rate_limit": { "operations": 0 } }),
                "rate_limit/operations",
            ),
        ] {
            let mut document = json!({ "path": "/a" });
            let fields = fields.as_object().unwrap().clone();
            document.as_object_mut().unwrap().extend(fields);
            let error = check(&json!({ "pmem": [document] })).unwrap_err();
            assert_eq!(error.pointer(), format!("/pmem/0/{pointer}"));
            assert_eq!(error.code(), ErrorCode::InvalidValue);
        }
        let devices = |count| json!({ "pmem": vec![json!({ "path": "/a" }); count] });
        check(&devices(MAX_DEVICES)).unwrap();
        let error = check(&devices(MAX_DEVICES + 1)).unwrap_err();
        assert_eq!(error.pointer(), "/pmem");
    }

    #[test]
    fn an_id_is_unique_among_all_devices() {
        let error = check(&json!({
            "disks": [{ "id": "data", "path": "/a" }],
            "pmem": [{ "id": "data", "path": "/b" }],
        }));
        assert_eq!(error.unwrap_err().pointer(), "/pmem/0/id");
    }

    #[test]
    fn only_a_read_only_image_can_be_in_a_vm_with_forks() {
        let mut document = json!({
            "lifecycle": { "forkable": true },
            "pmem": [{ "path": "/a", "read_only": true }],
        });
        check(&document).unwrap();
        document["pmem"][0]["read_only"] = json!(false);
        let error = check(&document).unwrap_err();
        assert_eq!(error.pointer(), "/pmem/0/read_only");
    }

    #[test]
    fn the_host_side_can_be_changed() {
        let document = json!({ "pmem": [{ "path": "/a", "rate_limit": { "operations": 5 } }] });
        let mut spec = check(&document).unwrap();
        let changes = json!({ "pmem": { "pmem0": { "path": "/b", "rate_limit": {} } } });
        let overrides = crate::SpecOverrides::from_value(changes.clone()).unwrap();
        assert_eq!(serde_json::to_value(&overrides).unwrap(), changes);
        overrides.apply_to(&mut spec).unwrap();
        assert_eq!(spec.pmem[0].path, PathBuf::from("/b"));
        assert_eq!(spec.pmem[0].rate_limit, Some(RateLimitSpec::default()));
        spec.validate().unwrap();
    }
}
