//! PCI devices of the host that the guest uses with its own drivers.

use kiln_units::PciAddress;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Step;
use crate::{HostUse, SpecError, VmSpec, schema};

/// The maximum number of host devices.
const MAX_DEVICES: usize = 16;

/// A PCI device of the host that the guest uses with its own driver, such as an NVMe disk, a
/// network card or a virtual function of one. The device must be bound to `vfio-pci`, and belongs
/// to the VM as long as the VM exists.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostDeviceSpec {
    /// The ID of the device. The default is `host0` for the first device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The PCI address on the host, such as `0000:01:00.0`. `lspci -D` lists the addresses.
    #[schemars(schema_with = "schema::pci_address")]
    #[schemars(extend("x-kiln-host-resource" = [HostUse::USE_PCI_DEVICE]))]
    pub address: PciAddress,
}

impl VmSpec {
    /// Checks the host devices, and that the VM uses no function that requires Kiln to see the
    /// memory writes of the devices, or to replace memory that they access. The IDs are checked
    /// with those of the other devices.
    pub(crate) fn check_host_devices(&self) -> Result<(), SpecError> {
        let addresses = self.host_devices.iter().map(|device| device.address);
        for (position, address) in addresses.enumerate() {
            let mut earlier = self.host_devices.iter().take(position);
            if earlier.any(|other| other.address == address) {
                let problem = format!("another host device has the address {address}");
                let error = SpecError::invalid(problem).within_field("address");
                let entry = error.within(Step::Entry(position));
                return Err(entry.within_field("host_devices"));
            }
        }
        let problem = if self.host_devices.is_empty() {
            return Ok(());
        } else if self.host_devices.len() > MAX_DEVICES {
            "a VM can have at most 16 host devices"
        } else if self.lifecycle.forkable {
            "a device cannot serve two VMs; remove `lifecycle.forkable`"
        } else if self.balloon.is_some() {
            "a device needs all of the guest memory, so none can be returned to the host; remove \
             `balloon`"
        } else if self.memory.track_changes {
            "Kiln does not see what a device writes to memory; remove `memory.track_changes`"
        } else {
            return Ok(());
        };
        Err(SpecError::invalid(problem).within_field("host_devices"))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Checks a spec with these additional fields, and returns the error as a text.
    fn problem(fields: &Value) -> Option<String> {
        let mut document = json!({
            "boot": { "kernel": "/vmlinux" },
            "host_devices": [{ "address": "01:00.0" }],
        });
        let fields = fields.as_object().unwrap().clone();
        document.as_object_mut().unwrap().extend(fields);
        let mut spec: VmSpec = serde_json::from_value(document).unwrap();
        spec.name_devices();
        spec.validate().err().map(|error| error.to_string())
    }

    #[test]
    fn a_device_excludes_functions_that_replace_memory() {
        assert_eq!(problem(&json!({})), None);
        let hotplug = json!({ "memory": { "size": "1GiB", "max": "2GiB" } });
        assert_eq!(problem(&hotplug), None);
        let same = json!([{ "address": "01:00.0" }, { "address": "0000:01:00.0" }]);
        for (fields, expected) in [
            (json!({ "balloon": {} }), "balloon"),
            (json!({ "lifecycle": { "forkable": true } }), "forkable"),
            (
                json!({ "memory": { "track_changes": true } }),
                "track_changes",
            ),
            (json!({ "host_devices": same }), "another host device"),
        ] {
            let problem = problem(&fields).unwrap();
            assert!(problem.contains("host_devices"), "{problem}");
            assert!(problem.contains(expected), "{problem}");
        }
    }
}
