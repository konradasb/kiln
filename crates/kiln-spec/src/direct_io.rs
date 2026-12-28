//! Checks for disks that bypass the page cache of the host.

use crate::{DiskSpec, SpecError};

impl DiskSpec {
    /// Checks that no disk server provides files of a disk with direct I/O. A server writes to
    /// these files through the page cache and shares them with other VMs.
    pub(crate) fn check_direct_io(&self) -> Result<(), SpecError> {
        if !self.direct_io {
            return Ok(());
        }
        let server = if self.server.is_some() {
            "server"
        } else if self.layer_server.is_some() {
            "layer_server"
        } else {
            return Ok(());
        };
        let problem = format!(
            "a disk server writes its files through the page cache; set `direct_io` to `false`, or \
             replace `{server}` with local files"
        );
        Err(SpecError::invalid(problem).within_field("direct_io"))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::VmSpec;

    use super::*;

    /// Returns the disk with these fields, or the error.
    fn disk(fields: &str) -> Result<DiskSpec, SpecError> {
        let toml = format!("boot.kernel = 'vmlinux'\ndisks = [{{ path = '/a', {fields} }}]");
        let mut spec = VmSpec::from_toml(&toml)?;
        spec.name_devices();
        spec.validate()?;
        Ok(spec.disks.remove(0))
    }

    #[test]
    fn the_page_cache_is_the_default() {
        let cached = disk("read_only = true").unwrap();
        assert!(!cached.direct_io);
        // Specs without the option are the same as before.
        let saved = serde_json::to_value(&cached).unwrap();
        assert!(saved.get("direct_io").is_none(), "{saved}");
        let direct = disk("direct_io = true, overlay = 'o', format = 'qcow2'").unwrap();
        assert_eq!(
            serde_json::to_value(&direct).unwrap()["direct_io"],
            json!(true)
        );
    }

    #[test]
    fn a_disk_server_requires_the_page_cache() {
        for (fields, server) in [
            ("server.image = 'i', read_only = true", "`server`"),
            (
                "overlay = 'o', layers = ['/s/a'], layer_server.socket = '/s'",
                "`layer_server`",
            ),
        ] {
            disk(fields).unwrap();
            let error = disk(&format!("{fields}, direct_io = true")).unwrap_err();
            let error = error.to_string();
            assert!(error.contains("set `direct_io` to `false`"), "{error}");
            assert!(error.contains(server), "{error}");
        }
    }
}
