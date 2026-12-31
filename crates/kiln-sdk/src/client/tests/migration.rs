//! Tests of migrations between two servers with simulated VMs. The simulated source writes nothing
//! but the maximum pause, and the destination has its VM at once.

use std::os::fd::AsFd;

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

/// Cancels a migration in this state, and returns its result.
fn cancel_in(state: SavingState) -> Result<Vm, Error> {
    let service = SimulatedService {
        migrating: Some(state),
        ..SimulatedService::default()
    };
    let source = Served::with(service, SavingState::Writing);
    let destination = Served::start();
    let vm = request("/vmlinux").started();
    source.client.create(&vm).unwrap();
    let (cancellation, trigger) = io::pipe().unwrap();
    let client = source.client.clone().with_cancellation(cancellation);
    let result = thread::scope(|scope| {
        let migrating = scope.spawn(|| client.migrate("web", &destination.client, &renamed("a")));
        source.wait_for_snapshot(true);
        drop(trigger);
        migrating.join().unwrap()
    });
    source.wait_for_snapshot(false);
    result
}

#[test]
fn a_cancelled_migration_without_a_response_has_an_unknown_outcome() {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let (cancellation, trigger) = io::pipe().unwrap();
    let source = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4096];
        assert_ne!(stream.read(&mut request).unwrap(), 0);
        drop(trigger);
        // The connection ends in place of a response.
        assert_eq!(stream.read(&mut request).unwrap(), 0);
    });
    let client = Client::new(&socket).with_cancellation(cancellation);
    let path = "/v1/vms/web/migrations";
    let error = client.send_migration(path, b"{}", io::stdin().as_fd());
    let error = error.unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::MigrationOutcomeUnknown));
    assert!(error.to_string().contains("was cancelled"), "{error}");
    fs::remove_file(socket).unwrap();
    source.join().unwrap();
}

#[test]
fn a_migration_is_cancelled_only_before_the_release_of_the_vm() {
    let cancelled = cancel_in(SavingState::Writing);
    assert!(matches!(cancelled, Err(Error::Cancelled)), "{cancelled:?}");
    let migrated = cancel_in(SavingState::Released);
    assert_eq!(migrated.unwrap().state, VmState::Stopped);
}
