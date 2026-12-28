//! Tests of the changes of the memory for vCPUs and devices, with simulated interfaces of the host.

use kiln_memory::Backing;

use super::*;

/// The range that the tests plug and unplug.
const BLOCK: RamRange = RamRange {
    start: GuestAddress::new(0),
    size: ByteSize::from_mib(2),
};

/// One of the two users of the memory.
#[derive(Debug, Default)]
struct User(Mutex<UserState>);

/// The state of a user.
#[derive(Clone, Copy, Debug, Default)]
struct UserState {
    /// Whether the user has access to the block.
    has_access: bool,
    /// Whether the host refuses to give it access.
    refuses_plug: bool,
    /// Whether the host refuses to end its access.
    refuses_unplug: bool,
}

impl User {
    /// Returns a user in this state.
    fn new(state: UserState) -> Arc<Self> {
        Arc::new(Self(Mutex::new(state)))
    }

    /// Returns whether the user has access to the block.
    fn has_access(&self) -> bool {
        self.0.lock().unwrap().has_access
    }
}

impl PluggableMemoryController for User {
    fn plug_memory(&self, _memory: &GuestMemory, _range: RamRange) -> Result<(), HypervisorError> {
        let mut state = self.0.lock().unwrap();
        if state.refuses_plug {
            return Err(refusal());
        }
        assert!(!state.has_access);
        state.has_access = true;
        Ok(())
    }

    fn unplug_memory(&self, _range: RamRange) -> Result<(), HypervisorError> {
        let mut state = self.0.lock().unwrap();
        if state.refuses_unplug {
            return Err(refusal());
        }
        assert!(state.has_access);
        state.has_access = false;
        Ok(())
    }
}

fn refusal() -> HypervisorError {
    HypervisorError::Refused {
        action: "change the memory",
        source: ErrorKind::OutOfMemory.into(),
    }
}

/// Returns the memory, and its controller for these users.
fn controller(vcpus: &Arc<User>, devices: &Arc<User>) -> (GuestMemory, DmaMemoryController) {
    let memory = GuestMemory::new(&[BLOCK], Backing::Private).unwrap();
    let controller = DmaMemoryController::new(memory.clone(), vcpus.clone(), devices.clone());
    (memory, controller)
}

#[test]
fn vcpus_and_devices_get_and_lose_memory_together() {
    let [vcpus, devices] = [(); 2].map(|()| User::new(UserState::default()));
    let (memory, controller) = controller(&vcpus, &devices);
    controller.plug_memory(&memory, BLOCK).unwrap();
    assert!(vcpus.has_access() && devices.has_access());
    controller.unplug_memory(BLOCK).unwrap();
    assert!(!vcpus.has_access() && !devices.has_access());
}

#[test]
fn a_failed_change_leaves_the_memory_as_it_was() {
    let vcpus = User::new(UserState::default());
    let devices = User::new(UserState {
        refuses_plug: true,
        ..UserState::default()
    });
    let (memory, plugging) = controller(&vcpus, &devices);
    let error = plugging.plug_memory(&memory, BLOCK).unwrap_err();
    assert!(matches!(error, HypervisorError::Refused { .. }), "{error}");
    assert!(!vcpus.has_access());

    let vcpus = User::new(UserState {
        has_access: true,
        refuses_unplug: true,
        ..UserState::default()
    });
    let devices = User::new(UserState {
        has_access: true,
        ..UserState::default()
    });
    let (_, unplugging) = controller(&vcpus, &devices);
    let error = unplugging.unplug_memory(BLOCK).unwrap_err();
    assert!(matches!(error, HypervisorError::Refused { .. }), "{error}");
    assert!(devices.has_access());
}

#[test]
fn a_change_that_cannot_be_undone_has_its_own_error() {
    let vcpus = User::new(UserState {
        refuses_unplug: true,
        ..UserState::default()
    });
    let devices = User::new(UserState {
        refuses_plug: true,
        ..UserState::default()
    });
    let (memory, plugging) = controller(&vcpus, &devices);
    let error = plugging.plug_memory(&memory, BLOCK).unwrap_err();
    let is_expected = |error| matches!(error, HypervisorError::MemoryNotRestored { .. });
    assert!(is_expected(error));

    let vcpus = User::new(UserState {
        has_access: true,
        refuses_unplug: true,
        ..UserState::default()
    });
    let devices = User::new(UserState {
        has_access: true,
        refuses_plug: true,
        ..UserState::default()
    });
    let (_, unplugging) = controller(&vcpus, &devices);
    assert!(is_expected(unplugging.unplug_memory(BLOCK).unwrap_err()));
}
