//! Tests of the records that remain after a restart of the host.

use std::os::unix::fs::PermissionsExt;
use std::slice;

use serde_json::Value;

use super::*;

/// A user with a runtime directory and an image store, which are deleted at the end of the test.
struct Host {
    /// The runtime directory.
    runtime: Scratch,
    /// The image store.
    store: ImageStore,
}

impl Host {
    fn new() -> Self {
        let runtime = Scratch::new();
        let store = ImageStore::new(runtime.0.path.with_extension("images"));
        let runtime = runtime.with_store(store.clone());
        Self { runtime, store }
    }

    /// Creates a background VM, whose process does not exist.
    fn add(&self, vm: &Vm) {
        let claim = self.runtime.0.vm(&vm.name).claim().unwrap();
        let path = claim.directory().write_background_vm(vm).unwrap();
        assert_eq!(path, Some(self.record(&vm.name)));
        claim.keep();
    }

    /// Empties the runtime directory, as a restart of the host does.
    fn restart(&self) {
        fs::remove_dir_all(&self.runtime.0.path).unwrap();
    }

    /// Returns the path of the record of a VM.
    fn record(&self, name: &str) -> PathBuf {
        self.store.vm_directory().join(name).join("vm.json")
    }

    /// Returns the names of the VMs that cannot be restored.
    fn lost(&self) -> Vec<String> {
        let lost = self.runtime.0.restore_all().unwrap();
        lost.into_iter().map(|lost| lost.name).collect()
    }
}

/// Returns a VM whose process has ended, with a value in its spec.
fn ended(name: &str) -> Vm {
    let mut vm = vm(name);
    // The kernel does not assign IDs of this size.
    vm.process = HostProcess { id: u32::MAX };
    vm.spec.boot.kernel = Some(format!("/kernels/{name}").into());
    vm
}

#[test]
fn a_vm_exists_after_a_restart_of_the_host() {
    let host = Host::new();
    for name in ["web", "db"] {
        host.add(&ended(name));
    }
    host.restart();
    assert_eq!(host.runtime.names(), ["db", "web"]);
    host.restart();
    let directory = host.runtime.0.find("web").unwrap();
    assert_eq!(directory.read_vm().unwrap().spec, ended("web").spec);
    assert!(directory.console_log().is_file());
    let vm = BackgroundVm::new(directory.clone()).vm().unwrap();
    assert_eq!(vm.state, VmState::Stopped);
    // The name stays reserved, also for the first command after the restart.
    host.restart();
    assert_eq!(code(directory.clone().claim()), Some(ErrorCode::NameTaken));
    // A new process needs the lock, which is free.
    assert!(directory.lock_after_end().unwrap().is_some());
}

#[test]
fn the_field_names_of_a_record_never_change() {
    let host = Host::new();
    let record = serde_json::json!({
        "runtime_directory": host.runtime.0.path,
        "process": { "id": 4711, "start_time": 1, "boot_id": "an earlier boot" },
        "spec": { "name": "web", "boot": { "kernel": "/kernels/web" } },
    });
    fs::create_dir_all(host.record("web").parent().unwrap()).unwrap();
    fs::write(host.record("web"), record.to_string()).unwrap();
    let vm = host.runtime.0.find("web").unwrap().read_vm().unwrap();
    assert_eq!(vm.process.id, 4711);
    host.add(&ended("db"));
    let written: Value = serde_json::from_slice(&fs::read(host.record("db")).unwrap()).unwrap();
    let names: Vec<_> = written.as_object().unwrap().keys().collect();
    assert_eq!(names, ["host", "process", "runtime_directory", "spec"]);
    assert_eq!(vm.spec.boot.kernel, Some("/kernels/web".into()));
}

#[test]
fn a_record_is_private() {
    let host = Host::new();
    host.add(&ended("web"));
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let record = host.record("web");
    assert_eq!(mode(&record), 0o600);
    assert_eq!(mode(record.parent().unwrap()), 0o700);
}

#[test]
fn a_record_follows_the_changes_of_the_vm() {
    let host = Host::new();
    host.add(&ended("web"));
    let mut vm = ended("web");
    vm.spec.boot.kernel = Some("/kernels/new".into());
    host.runtime.0.vm("web").write_vm(&vm).unwrap();
    host.restart();
    let restored = host.runtime.0.find("web").unwrap().read_vm().unwrap();
    assert_eq!(restored.spec, vm.spec);
}

#[test]
fn a_migrated_vm_does_not_start_after_a_restart() {
    let host = Host::new();
    host.add(&ended("web"));
    let find = || BackgroundVm::new(host.runtime.0.find("web").unwrap());
    find().record_migration().unwrap();
    host.restart();
    // A later change keeps the marker.
    let directory = host.runtime.0.find("web").unwrap();
    directory.write_vm(&directory.read_vm().unwrap()).unwrap();
    host.restart();
    let stop = find().vm().unwrap().stop.unwrap();
    assert_eq!(stop.reason, StopReason::Migrated);
    let failure = find().start().unwrap_err();
    assert!(failure.detail.contains("has migrated"), "{failure:?}");
}

#[test]
fn a_vm_in_the_foreground_has_no_record() {
    let host = Host::new();
    host.runtime.add("web");
    assert!(!host.record("web").exists());
    host.restart();
    assert_eq!(host.runtime.names(), [""; 0]);
}

#[test]
fn a_removed_vm_does_not_exist_after_a_restart() {
    let host = Host::new();
    host.add(&ended("web"));
    let directory = host.runtime.0.vm("web");
    // The rest of a command that was killed.
    fs::write(host.record("web").with_extension("json.4711"), "").unwrap();
    let lock = directory.lock_after_end().unwrap().unwrap();
    directory.remove_record().unwrap();
    directory.remove(&lock).unwrap();
    assert_eq!(host.runtime.names(), [""; 0]);
    assert!(!host.record("web").parent().unwrap().exists());
}

#[test]
fn a_damaged_record_is_reported_and_kept() {
    let host = Host::new();
    for name in ["web", "db"] {
        host.add(&ended(name));
    }
    let record = host.record("web");
    let mut newer: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    newer["spec"]["invented"] = true.into();
    for content in [Vec::new(), newer.to_string().into_bytes()] {
        fs::write(&record, &content).unwrap();
        host.restart();
        // The other VM does not depend on it.
        assert_eq!(host.runtime.names(), ["db"]);
        assert_eq!(host.lost(), ["web"]);
        let not_usable = Some(ErrorCode::RuntimeDirectoryNotUsable);
        assert_eq!(code(host.runtime.0.find("web")), not_usable);
        assert_eq!(code(host.runtime.0.vm("web").claim()), not_usable);
        assert!(host.runtime.0.vm("web").has_damaged_record());
        assert_eq!(fs::read(&record).unwrap(), content);
    }
    host.runtime.0.vm("web").remove_record().unwrap();
    assert_eq!(host.lost(), [""; 0]);
}

#[test]
fn a_damaged_document_is_replaced_by_the_record() {
    let host = Host::new();
    host.add(&ended("web"));
    let web = host.runtime.0.vm("web");
    let document = host.runtime.0.path.join("web/vm.json");
    fs::write(&document, "").unwrap();
    // The process of the VM has the lock.
    let lock = web.lock_after_end().unwrap().unwrap();
    assert!(host.runtime.0.find("web").unwrap().has_damaged_document());
    drop(lock);
    let restored = host.runtime.0.find("web").unwrap().read_vm().unwrap();
    assert_eq!(restored.spec, ended("web").spec);

    // Without a record, only the user can decide.
    fs::write(&document, "").unwrap();
    fs::write(host.record("web"), "").unwrap();
    assert!(host.runtime.0.find("web").unwrap().has_damaged_document());
}

#[test]
fn a_damaged_child_releases_its_name() {
    let host = Host::new();
    let web = host.runtime.0.vm("web-1");
    let claim = web.clone().claim().unwrap();
    fs::write(host.runtime.0.path.join("web-1/vm.json.fork"), "").unwrap();
    // The process of the child has the lock.
    assert!(!web.remove_damaged_child().unwrap());
    claim.keep();
    web.clone().claim().unwrap_err();
    assert!(web.remove_damaged_child().unwrap());
    drop(web.claim().unwrap());

    host.add(&ended("web"));
    assert!(!host.runtime.0.vm("web").remove_damaged_child().unwrap());
    assert!(!host.runtime.0.vm("none").remove_damaged_child().unwrap());
    assert_eq!(host.runtime.names(), ["web"]);
}

#[test]
fn a_damaged_file_is_named_with_the_way_to_remove_the_vm() {
    let host = Host::new();
    host.add(&ended("web"));
    let web = host.runtime.0.vm("web");
    for file in ["vm.json.fork", "vm.json.merge"] {
        fs::write(host.record("web").with_file_name(file), "").unwrap();
    }
    // The error quotes the value.
    let record = r#"{ "name": "web", "state": "\n\u001b[2J" }"#;
    fs::write(host.runtime.0.path.join("web/vm.json"), record).unwrap();
    for (failure, file) in [
        (web.unfinished_fork().unwrap_err(), "vm.json.fork"),
        (web.unfinished_merge().unwrap_err(), "vm.json.merge"),
        (web.read_vm().unwrap_err(), "web/vm.json"),
    ] {
        assert_eq!(failure.code, ErrorCode::RuntimeDirectoryNotUsable);
        assert!(failure.detail.contains(file), "{failure:?}");
        assert!(!failure.detail.contains(char::is_control), "{failure:?}");
        assert!(failure.fix.unwrap().contains("`kiln rm web`"));
    }
}

#[test]
fn a_vm_whose_process_still_runs_is_not_started_again() {
    let host = Host::new();
    let mut vm = ended("web");
    vm.process = HostProcess { id: process::id() };
    host.add(&vm);
    // The runtime directory disappears after the logout of the user.
    host.restart();
    assert_eq!(host.runtime.names(), [""; 0]);
    let failure = host.runtime.0.find("web").unwrap_err();
    assert_eq!(failure.code, ErrorCode::RuntimeDirectoryNotUsable);
    let command = format!("kill {}", process::id());
    assert!(failure.fix.unwrap().contains(&command));
}

#[test]
fn a_vm_belongs_to_one_runtime_directory() {
    let host = Host::new();
    host.add(&ended("web"));
    let other = Scratch::new();
    let other = other.with_store(host.store.clone());
    assert_eq!(other.names(), [""; 0]);
    let directory = other.0.vm("web");
    let elsewhere = directory.check_that_it_is_not_elsewhere();
    assert_eq!(code(elsewhere), Some(ErrorCode::NameTaken));
    // A VM with the same name is possible, but does not replace the record.
    let claim = directory.claim().unwrap();
    let mut vm = ended("web");
    vm.spec.boot.kernel = None;
    assert_eq!(claim.directory().write_background_vm(&vm).unwrap(), None);
    claim.directory().write_vm(&vm).unwrap();
    claim.directory().remove_record().unwrap();
    host.restart();
    let restored = host.runtime.0.find("web").unwrap().read_vm().unwrap();
    assert_eq!(restored.spec, ended("web").spec);
}

#[test]
fn a_vm_of_another_host_is_not_restored() {
    let host = Host::new();
    host.add(&ended("web"));
    assert_eq!(host.runtime.0.specs_elsewhere().unwrap(), []);
    host.restart();
    let path = host.record("web");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["host"] = "sha256:other".into();
    fs::write(&path, record.to_string()).unwrap();
    assert_eq!(host.runtime.names(), [""; 0]);
    let directory = host.runtime.0.vm("web");
    let elsewhere = directory.check_that_it_is_not_elsewhere();
    assert_eq!(code(elsewhere), Some(ErrorCode::NameTaken));
    // Its spec still protects the files that it needs.
    let specs = host.runtime.0.specs_elsewhere().unwrap();
    assert_eq!(specs, [ended("web").spec]);
    directory.remove_record().unwrap();
    assert!(path.exists());
}

#[test]
fn an_arrived_vm_with_the_name_of_its_source_has_a_record() {
    let source = Host::new();
    source.add(&ended("web"));
    let other = Scratch::new();
    let other = other.with_store(source.store.clone());
    let arrived = |kernel: &str| {
        let mut vm = ended("web");
        vm.spec.boot.kernel = Some(kernel.into());
        vm
    };
    let claim = other.0.vm("web").claim().unwrap();
    let written = claim.directory().write_arrived_vm(&arrived("/first"));
    let arrival = source.record("web").with_extension("json.arrived");
    assert_eq!(written.unwrap(), Some(arrival.clone()));
    claim.keep();
    // The record follows changes, and protects the files that the VM needs.
    let changed = arrived("/second");
    other.0.vm("web").write_vm(&changed).unwrap();
    assert_eq!(
        source.runtime.0.specs_elsewhere().unwrap(),
        slice::from_ref(&changed.spec)
    );
    // The VM exists after a restart of the host, before and after the removal of the source.
    let restored = || {
        fs::remove_dir_all(&other.0.path).unwrap();
        other.0.find("web").unwrap().read_vm().unwrap().spec
    };
    assert_eq!(restored(), changed.spec);
    remove(&source.runtime.0.vm("web"));
    assert!(!arrival.exists());
    assert_eq!(restored(), changed.spec);
    assert_eq!(source.runtime.names(), [""; 0]);
    remove(&other.0.vm("web"));
    assert!(!source.record("web").parent().unwrap().exists());
}

/// Hosts that share a store can each have a VM with the same name, for example after two migrations
/// whose sources were not removed.
#[test]
fn an_arrived_vm_does_not_replace_the_record_of_another_one() {
    let source = Host::new();
    source.add(&ended("web"));
    let arrivals = [Scratch::new(), Scratch::new()];
    let [first, second] = arrivals.map(|host| host.with_store(source.store.clone()));
    let arrive = |host: &Scratch| {
        let claim = host.0.vm("web").claim().unwrap();
        let written = claim.directory().write_arrived_vm(&ended("web"));
        claim.keep();
        written.unwrap()
    };
    let arrival = arrive(&first).unwrap();
    let record = fs::read(&arrival).unwrap();
    assert_eq!(arrive(&second), None);
    assert_eq!(fs::read(&arrival).unwrap(), record);
    remove(&second.0.vm("web"));
    assert_eq!(fs::read(&arrival).unwrap(), record);
}

#[test]
fn the_removal_of_an_arrived_vm_keeps_the_record_of_its_source() {
    let source = Host::new();
    source.add(&ended("web"));
    let other = Scratch::new();
    let other = other.with_store(source.store.clone());
    let claim = other.0.vm("web").claim().unwrap();
    let arrived = claim.directory().write_arrived_vm(&ended("web")).unwrap();
    claim.directory().remove_record().unwrap();
    assert!(!arrived.unwrap().exists());
    source.restart();
    assert_eq!(source.runtime.names(), ["web"]);
}

#[test]
fn an_arrived_vm_keeps_its_unfinished_changes() {
    for removes_source in [true, false] {
        let source = Host::new();
        source.add(&ended("web"));
        let other = Scratch::new();
        let other = other.with_store(source.store.clone());
        let claim = other.0.vm("web").claim().unwrap();
        claim.directory().write_arrived_vm(&ended("web")).unwrap();
        claim.keep();
        let (of_source, arrived) = (source.runtime.0.vm("web"), other.0.vm("web"));
        let unfinished = |path: &str| UnfinishedFork::Parent {
            new_overlays: [("disk0".to_owned(), vec![path.into()])].into(),
        };
        let merge = |path: &str| UnfinishedMerge {
            disk: "disk0".to_owned(),
            layers: Vec::new(),
            merged: path.into(),
        };
        for (vm, path) in [(&of_source, "/of-source"), (&arrived, "/arrived")] {
            vm.write_unfinished_fork(&unfinished(path)).unwrap();
            vm.write_unfinished_merge(&merge(path)).unwrap();
            drop(vm.begin_migration(path).unwrap());
        }
        let (removed, left, path) = if removes_source {
            (&of_source, &arrived, "/arrived")
        } else {
            (&arrived, &of_source, "/of-source")
        };
        removed.remove_record().unwrap();
        assert_eq!(left.unfinished_fork().unwrap(), Some(unfinished(path)));
        assert_eq!(left.unfinished_merge().unwrap(), Some(merge(path)));
        let migration = left.unfinished_migration().unwrap().unwrap();
        let failure = migration.failure("web", VmState::Stopped);
        assert!(failure.detail.contains(path));
        left.remove_record().unwrap();
        assert!(!source.record("web").parent().unwrap().exists());
    }
}

#[test]
fn concurrent_commands_restore_a_vm_once() {
    let host = Host::new();
    host.add(&ended("web"));
    for _ in 0..50 {
        host.restart();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| assert_eq!(host.runtime.0.find("web").unwrap().name(), "web"));
            }
        });
        assert_eq!(host.runtime.names(), ["web"]);
    }
}

/// Returns the runtime directory of a host for a command with another image store.
fn with_other_store(host: &Host) -> (RuntimeDirectory, ImageStore) {
    let store = ImageStore::new(host.runtime.0.path.with_extension("other"));
    let directory = RuntimeDirectory {
        path: host.runtime.0.path.clone(),
        store: Some(store.clone()),
    };
    (directory, store)
}

/// Removes a VM like `kiln rm`.
fn remove(directory: &VmDirectory) {
    let lock = directory.lock_after_end().unwrap().unwrap();
    directory.remove_record().unwrap();
    directory.remove(&lock).unwrap();
}

#[test]
fn a_vm_belongs_to_the_store_of_its_creation() {
    let host = Host::new();
    host.add(&ended("web"));
    host.restart();
    assert_eq!(host.runtime.names(), ["web"]);
    let (commands, other) = with_other_store(&host);
    let directory = commands.find("web").unwrap();
    assert_eq!(directory.store().unwrap().as_ref(), Some(&host.store));
    let mut vm = ended("web");
    vm.spec.boot.kernel = Some("/kernels/new".into());
    directory.write_vm(&vm).unwrap();
    let record = directory.write_background_vm(&vm).unwrap();
    assert_eq!(record, Some(host.record("web")));
    assert!(!other.directory().exists());
    host.restart();
    let restored = host.runtime.0.find("web").unwrap().read_vm().unwrap();
    assert_eq!(restored.spec, vm.spec);

    remove(&commands.find("web").unwrap());
    assert_eq!(host.runtime.names(), [""; 0]);
    // The name is free, and a new VM belongs to the store of its own command.
    let claim = commands.vm("web").claim().unwrap();
    claim.directory().write_vm(&vm).unwrap();
    assert_eq!(claim.directory().store().unwrap(), Some(other));
}

#[test]
fn a_directory_without_a_store_uses_that_of_the_command() {
    let host = Host::new();
    host.add(&ended("web"));
    // Kiln 1.0 creates neither file.
    let path = host.runtime.0.path.join("web/store");
    fs::remove_file(&path).unwrap();
    fs::remove_file(host.record("web")).unwrap();
    let directory = host.runtime.0.find("web").unwrap();
    assert_eq!(directory.store().unwrap().as_ref(), Some(&host.store));
    directory.write_vm(&ended("web")).unwrap();
    assert!(!host.record("web").exists());
    // `kiln start` creates the VM again, and records it.
    directory.write_background_vm(&ended("web")).unwrap();
    assert!(path.exists() && host.record("web").exists());
    remove(&directory);
    assert_eq!(host.runtime.names(), [""; 0]);

    // Kiln 1.0 does not remove this file.
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(&path, "/removed").unwrap();
    assert_eq!(directory.store().unwrap().as_ref(), Some(&host.store));
    host.add(&ended("web"));
    assert_eq!(directory.store().unwrap().as_ref(), Some(&host.store));
}

#[test]
fn an_invalid_store_is_reported() {
    let host = Host::new();
    host.add(&ended("web"));
    let path = host.runtime.0.path.join("web/store");
    let directory = host.runtime.0.vm("web");
    let not_usable = Some(ErrorCode::RuntimeDirectoryNotUsable);
    let too_long = format!("/{}", "a".repeat(5000));
    for content in ["", "images", "../images", "/images\0", &too_long] {
        fs::write(&path, content).unwrap();
        assert_eq!(code(directory.store()), not_usable, "{content}");
        assert_eq!(code(directory.remove_record()), not_usable, "{content}");
    }
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("/etc/hostname", &path).unwrap();
    assert_eq!(code(directory.store()), not_usable);
    assert!(host.record("web").exists());
}

#[test]
fn a_change_requires_space_for_the_record() {
    let host = Host::new();
    host.add(&ended("web"));
    let directory = host.runtime.0.vm("web");
    let record = host.record("web");
    let before = fs::read(&record).unwrap();
    directory.check_writable(&ended("web")).unwrap();
    assert_eq!(fs::read(&record).unwrap(), before);
    let parent = record.parent().unwrap();
    assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    // A directory in place of the file simulates a full file system.
    let unfinished = format!("vm.json.{}", std::process::id());
    fs::create_dir(parent.join(unfinished)).unwrap();
    let failure = directory.check_writable(&ended("web")).unwrap_err();
    assert_eq!(failure.code, ErrorCode::RuntimeDirectoryNotUsable);
}

#[test]
fn a_failed_write_leaves_no_temporary_file() {
    let host = Host::new();
    host.add(&ended("web"));
    let directory = host.runtime.0.vm("web");
    let fork = UnfinishedFork::Parent {
        new_overlays: Overlays::new(),
    };
    // Directories in place of the files let the last step of each write fail.
    let record = host.record("web");
    fs::remove_file(&record).unwrap();
    for path in [record.clone(), record.with_extension("json.fork")] {
        fs::create_dir(&path).unwrap();
    }
    assert!(directory.write_vm(&ended("web")).is_err());
    assert!(directory.write_unfinished_fork(&fork).is_err());
    let entries = fs::read_dir(record.parent().unwrap()).unwrap();
    assert_eq!(entries.count(), 2);
}
