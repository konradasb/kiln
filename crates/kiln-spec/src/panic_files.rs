//! The files that Kiln writes when the guest kernel panics: a crash dump or a snapshot.

use crate::{SpecError, VhostUserSpec, VmSpec};

impl VmSpec {
    /// Checks that the VM can be saved in the way that the spec requires for a panic. Otherwise the
    /// first panic would show the problem.
    pub(crate) fn check_panic_files(&self) -> Result<(), SpecError> {
        let is_stateless = |device: &VhostUserSpec| device.kind.is_stateless();
        let problem = if self.lifecycle.panic_snapshot.is_none() {
            return Ok(());
        } else if self.lifecycle.panic_dump.is_some() {
            "a panic can cause a snapshot or a crash dump, but not both; remove \
             `lifecycle.panic_dump`, and use `kiln dump` after a restore of the snapshot"
        } else if !self.host_devices.is_empty() {
            "a snapshot cannot contain the state of a PCI device of the host; remove \
             `host_devices`, or use `lifecycle.panic_dump`"
        } else if !self.vhost_user.iter().all(is_stateless) {
            "a snapshot cannot contain the state of the back end of a vhost-user device; use \
             `lifecycle.panic_dump`"
        } else {
            return Ok(());
        };
        let error = SpecError::invalid(problem).within_field("panic_snapshot");
        Err(error.within_field("lifecycle"))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Returns the result of the validation of a spec with a snapshot at a panic and these
    /// additional fields.
    fn check(fields: &Value) -> Result<(), SpecError> {
        let mut document = json!({
            "boot": { "kernel": "/vmlinux" },
            "lifecycle": { "panic_snapshot": "/panic" },
        });
        let fields = fields.as_object().unwrap().clone();
        document.as_object_mut().unwrap().extend(fields);
        let mut spec = VmSpec::from_value(document)?;
        spec.name_devices();
        spec.validate()
    }

    #[test]
    fn a_vm_whose_state_is_in_the_process_can_be_saved_at_a_panic() {
        check(&json!({})).unwrap();
        check(&json!({ "vhost_user": [{ "type": "block", "socket": "/s" }] })).unwrap();
    }

    #[test]
    fn a_panic_snapshot_that_would_fail_is_refused() {
        for fields in [
            json!({ "lifecycle": { "panic_snapshot": "/panic", "panic_dump": "/core" } }),
            json!({ "host_devices": [{ "address": "0000:01:00.0" }] }),
            json!({ "vhost_user": [{ "type": "file-system", "socket": "/s" }] }),
        ] {
            let error = check(&fields).unwrap_err();
            assert_eq!(error.pointer(), "/lifecycle/panic_snapshot", "{error}");
        }
    }
}
