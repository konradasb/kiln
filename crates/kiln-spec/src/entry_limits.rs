//! Limits for the number of entries in lists and maps, which apply while a document is parsed.
//!
//! The state of an untrusted snapshot can be large. An entry such as `{}` has 2 bytes in the
//! document, but hundreds in memory, so a check of the finished list would be too late. A list
//! whose entries need about as much memory as their text has no limit here: the maximum size of
//! the document limits it as well.

use std::collections::BTreeMap;
use std::fmt::{self, Formatter};
use std::marker::PhantomData;
use std::path::PathBuf;

use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};

use crate::{
    DiskSpec, HostDeviceSpec, NetworkSpec, PmemSpec, RateLimitSpec, ShareSpec, VhostUserSpec,
};

/// The maximum number of devices of one kind. A VM has fewer PCI slots, so the creation of the VM
/// reports a smaller excess.
const MAX_DEVICES: usize = 256;

/// The maximum number of entries in a map. Kiln accepts a spec only in a document of at most 1 MiB,
/// which has no room for more.
const MAX_MAP_ENTRIES: usize = 1 << 17;

/// Deserializes a list with an entry for each device of one kind. Reading ends with an error at the
/// first entry over the limit. `field` is the name of the list for the error.
///
/// # Errors
///
/// Fails for an invalid entry, and if there are more entries than a VM can have devices.
pub fn list_of_devices<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    field: &'static str,
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    deserializer.deserialize_seq(LimitedEntries {
        field,
        limit: MAX_DEVICES,
        entries: PhantomData::<Vec<T>>,
    })
}

/// Deserializes the field `disks`.
pub(crate) fn disks<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<DiskSpec>, D::Error> {
    list_of_devices("disks", source)
}

/// Deserializes the field `networks`.
pub(crate) fn networks<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<NetworkSpec>, D::Error> {
    list_of_devices("networks", source)
}

/// Deserializes the field `shares`.
pub(crate) fn shares<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<ShareSpec>, D::Error> {
    list_of_devices("shares", source)
}

/// Deserializes the field `vhost_user`.
pub(crate) fn vhost_user<'de, D: Deserializer<'de>>(
    source: D,
) -> Result<Vec<VhostUserSpec>, D::Error> {
    list_of_devices("vhost_user", source)
}

/// Deserializes the field `pmem`.
pub(crate) fn pmem<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<PmemSpec>, D::Error> {
    list_of_devices("pmem", source)
}

/// Deserializes the field `host_devices`.
pub(crate) fn host_devices<'de, D: Deserializer<'de>>(
    source: D,
) -> Result<Vec<HostDeviceSpec>, D::Error> {
    list_of_devices("host_devices", source)
}

/// Deserializes the field `rate_limits`.
pub(crate) fn rate_limits<'de, D: Deserializer<'de>>(
    source: D,
) -> Result<BTreeMap<String, RateLimitSpec>, D::Error> {
    map("rate_limits", source)
}

/// Deserializes the field `vsock.host_ports`.
pub(crate) fn host_ports<'de, D: Deserializer<'de>>(
    source: D,
) -> Result<BTreeMap<u32, PathBuf>, D::Error> {
    map("host_ports", source)
}

/// Deserializes a map. `field` is its name for the error.
fn map<'de, D: Deserializer<'de>, K: Deserialize<'de> + Ord, V: Deserialize<'de>>(
    field: &'static str,
    source: D,
) -> Result<BTreeMap<K, V>, D::Error> {
    source.deserialize_map(LimitedEntries {
        field,
        limit: MAX_MAP_ENTRIES,
        entries: PhantomData::<BTreeMap<K, V>>,
    })
}

/// Collects the entries of a list or a map of the type `C`.
struct LimitedEntries<C> {
    /// The name of the field.
    field: &'static str,
    /// The maximum number of entries.
    limit: usize,
    /// The type of the collection.
    entries: PhantomData<C>,
}

impl<C> LimitedEntries<C> {
    /// Fails if a collection with this many entries has no room for another one.
    fn check_room<E: Error>(&self, count: usize) -> Result<(), E> {
        if count < self.limit {
            return Ok(());
        }
        let Self { field, limit, .. } = self;
        Err(E::custom(format_args!(
            "a VM can have at most {limit} entries in `{field}`"
        )))
    }
}

impl<'de, T: Deserialize<'de>> Visitor<'de> for LimitedEntries<Vec<T>> {
    type Value = Vec<T>;

    fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sequence")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Vec<T>, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = access.next_element()? {
            self.check_room(entries.len())?;
            entries.push(entry);
        }
        Ok(entries)
    }
}

impl<'de, K, V> Visitor<'de> for LimitedEntries<BTreeMap<K, V>>
where
    K: Deserialize<'de> + Ord,
    V: Deserialize<'de>,
{
    type Value = BTreeMap<K, V>;

    fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("a map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<BTreeMap<K, V>, A::Error> {
        let mut entries = BTreeMap::new();
        while let Some((name, value)) = access.next_entry()? {
            self.check_room(entries.len())?;
            entries.insert(name, value);
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;
    use serde_json::{Value, json};

    use super::*;
    use crate::VmSpec;

    /// The fields with a limit in the spec of a VM, each with an entry of its list.
    fn lists() -> [(&'static str, Value); 6] {
        [
            ("disks", json!({ "path": "" })),
            ("networks", json!({})),
            ("shares", json!({ "path": "" })),
            ("vhost_user", json!({ "type": "block", "socket": "" })),
            ("pmem", json!({ "path": "" })),
            ("host_devices", json!({ "address": "01:00.0" })),
        ]
    }

    #[test]
    fn a_list_of_devices_has_a_limit() {
        for (field, entry) in lists() {
            let longest = json!({ field: vec![entry.clone(); MAX_DEVICES] });
            VmSpec::from_value(longest.clone()).unwrap();
            serde_json::from_value::<VmSpec>(longest).unwrap();

            let too_long = json!({ field: vec![entry; MAX_DEVICES + 1] });
            let error = VmSpec::from_value(too_long.clone()).unwrap_err();
            assert_eq!(error.code(), ErrorCode::InvalidValue);
            assert_eq!(error.pointer(), format!("/{field}"));
            // The machine state is parsed without the reader that adds the location.
            let error = serde_json::from_value::<VmSpec>(too_long).unwrap_err();
            let expected = format!("a VM can have at most 256 entries in `{field}`");
            assert!(error.to_string().contains(&expected), "{error}");
        }
    }

    #[test]
    fn the_entries_after_the_limit_are_not_read() {
        for (field, entry) in lists() {
            // The last entry is invalid.
            let entries = format!("{entry},").repeat(MAX_DEVICES + 1);
            let text = format!(r#"{{ "{field}": [{entries} 0] }}"#);
            let error = serde_json::from_str::<VmSpec>(&text).unwrap_err();
            assert!(error.to_string().contains("at most 256"), "{error}");
        }
    }

    #[test]
    fn a_map_has_a_limit() {
        let ports = |count: usize| {
            let ports: BTreeMap<_, _> = (0..count).map(|port| (port, "")).collect();
            serde_json::from_value::<VmSpec>(json!({ "vsock": { "host_ports": ports } }))
        };
        let groups = |count: usize| {
            let names = (0..count).map(|number| number.to_string());
            let groups: BTreeMap<_, _> = names.map(|name| (name, json!({}))).collect();
            serde_json::from_value::<VmSpec>(json!({ "rate_limits": groups }))
        };
        ports(MAX_MAP_ENTRIES).unwrap();
        groups(MAX_MAP_ENTRIES).unwrap();
        let error = ports(MAX_MAP_ENTRIES + 1).unwrap_err().to_string();
        assert!(error.contains("131072 entries in `host_ports`"), "{error}");
        let error = groups(MAX_MAP_ENTRIES + 1).unwrap_err().to_string();
        assert!(error.contains("131072 entries in `rate_limits`"), "{error}");
    }
}
