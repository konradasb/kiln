//! Tests of migrations between two servers with simulated VMs. The simulated source writes nothing
//! but the maximum pause, and the destination has its VM at once.

use kiln_spec::SpecOverrides;

use super::*;
use crate::MigrationOptions;

/// Returns options with this name at the destination.
fn renamed(name: &str) -> MigrationOptions {
    MigrationOptions {
        overrides: SpecOverrides {
            name: Some(name.to_owned()),
            ..SpecOverrides::default()
        },
        max_pause: Some(Duration::from_micros(1)),
        copy_overlays: vec!["root".to_owned()],
    }
}

#[test]
fn a_vm_moves_to_another_process() {
    let (source, destination) = (Served::start(), Served::start());
    let (source, destination) = (&source.client, &destination.client);
    let missing = source.migrate("web", destination, &renamed("web-2"));
    assert_eq!(missing.unwrap_err().code(), Some(ErrorCode::VmNotFound));
    assert_eq!(destination.vms().unwrap(), []);

    source.create(&request("/vmlinux").started()).unwrap();
    let vm = source.migrate("web", destination, &renamed("web-2"));
    assert_eq!(vm.unwrap().state, VmState::Stopped);
    assert_eq!(destination.vm("web-2").unwrap().state, VmState::Running);
    let occupied = source.migrate("web", destination, &MigrationOptions::default());
    assert_eq!(occupied.unwrap_err().code(), Some(ErrorCode::VmExists));
}
