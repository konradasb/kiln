//! The runtime directory that `kiln serve --detach` has reserved for the future VM of this process.
//!
//! The VM then becomes a background VM like one of `kiln run --detach`: it has the name and the
//! default resources of the directory, and is recorded there. This process records it, because the
//! VM can come from another host.

use std::path::PathBuf;

use kiln_error_codes::ErrorCode;
use kiln_spec::{SpecOverrides, VmSpec};
use kiln_vmm::Vm;

use super::document;
use crate::background::own_resources::{complete_overrides, complete_spec};
use crate::failure::Failure;
use crate::runtime_directory::{Claim, VmDirectory};

/// Completes the spec of a new VM, if a directory is reserved for it.
pub(super) fn fit_spec(reserved: Option<&Claim>, spec: &mut VmSpec) -> Result<(), Failure> {
    let Some(claim) = reserved else {
        return Ok(());
    };
    let directory = claim.directory();
    take_name(&mut spec.name, directory.name())?;
    complete_spec(spec, directory)
}

/// Completes the overrides of a restored or migrated VM, if a directory is reserved for it. `saved`
/// is its spec without the overrides.
pub(super) fn fit_overrides(
    reserved: Option<&Claim>,
    saved: &VmSpec,
    overrides: &mut SpecOverrides,
) -> Result<(), Failure> {
    let Some(claim) = reserved else {
        return Ok(());
    };
    let directory = claim.directory();
    take_name(&mut overrides.name, directory.name())?;
    complete_overrides(saved, overrides, directory)
}

/// Records the VM in the reserved directory, if there is one. It is visible in `kiln ps` from now
/// on. `write` is the method for its origin. Returns the path of the record that remains after a
/// restart of the host, if there is one.
pub(super) fn record(
    reserved: Option<&Claim>,
    vm: &Vm,
    write: impl FnOnce(&VmDirectory, &kiln_api::Vm) -> Result<Option<PathBuf>, Failure>,
) -> Result<Option<PathBuf>, Failure> {
    let Some(claim) = reserved else {
        return Ok(None);
    };
    let path = write(claim.directory(), &document(vm))?;
    claim.directory().unmark_as_waiting();
    Ok(path)
}

/// Sets the reserved name, unless the request contains another one.
fn take_name(name: &mut Option<String>, reserved: &str) -> Result<(), Failure> {
    let name = name.get_or_insert_with(|| reserved.to_owned());
    if name == reserved {
        return Ok(());
    }
    Err(Failure {
        code: ErrorCode::InvalidValue,
        detail: format!("this process waits for a VM with the name `{reserved}`, not `{name}`"),
        fix: Some(format!("leave the name out, or change it to `{reserved}`")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vm_takes_the_reserved_name() {
        let mut name = None;
        take_name(&mut name, "web").unwrap();
        assert_eq!(name.as_deref(), Some("web"));
        take_name(&mut name, "web").unwrap();
        let failure = take_name(&mut name, "database").unwrap_err();
        assert_eq!(failure.code, ErrorCode::InvalidValue);
        assert_eq!(name.as_deref(), Some("web"));
    }
}
