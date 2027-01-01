//! Every operation on a VM without `lifecycle.forkable` and `lifecycle.hotplug`.
//!
//! The control thread of such a VM has the narrowest system call filter. A system call that is only
//! in the filters for forks or hotplug ends the VM with signal 31. Most tests of these features use
//! the wider filters, and cannot detect this error.
//!
//! The operations run one after another on a VM with one kind of device, and again after its
//! restore from a snapshot. The tables of this module must contain every operation of the API and
//! every field of the VM spec: other tests compare them with the documentation of the API.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use kiln_lab_files::wait_until;
use kiln_sdk::Client;
use serde_json::Value;

use crate::balloon::balloon;
use crate::disk_server::serve;
use crate::migration::wait_for_vm;
use crate::shares::WRITE_ROUNDS;
use crate::user::{COUNT, User};
use crate::vhost_net::enter_with_taps;

/// A guest script that counts, and runs the guest agent.
const COUNT_WITH_AGENT: &str = "busybox mount -t devtmpfs none /dev; \
    busybox mount -t proc none /proc; busybox mount -t sysfs none /sys; \
    i=0; while true; do echo COUNT $i; i=$((i + 1)); busybox usleep 20000; done & exec kiln-agent";

/// A kind of device.
struct Device {
    /// The fields of the VM spec that `options` sets.
    fields: &'static [&'static str],
    /// The options of `kiln run`.
    options: fn(&User) -> Vec<String>,
    /// The guest script, which prints output continuously.
    script: &'static str,
    /// Changes the device of the running VM. The function runs several times for a VM.
    change: fn(&User),
    /// The options of `kiln migrate`.
    migration: &'static [&'static str],
}

/// A device without options and changes, for the other fields.
const PLAIN: Device = Device {
    fields: &[],
    options: |_| Vec::new(),
    script: COUNT,
    change: |_| {},
    migration: &[],
};

/// The kinds of devices. Each VM has one of them, so that a filter for one device cannot hide that
/// the filter for another one is too narrow.
const DEVICES: &[Device] = &[
    Device {
        fields: &["balloon"],
        options: |_| vec!["--set=balloon.size=16MiB".to_owned()],
        change: |user| {
            balloon(user, &["--size=32MiB"]);
            wait_until("a larger balloon", || {
                balloon(user, &[])["actual_size"] == "32MiB"
            });
        },
        ..PLAIN
    },
    Device {
        fields: &["cpu", "memory"],
        options: |_| {
            let options = ["cpu.max=2", "memory.max=1GiB", "memory.track_changes=true"];
            options.map(|option| format!("--set={option}")).to_vec()
        },
        change: |user| {
            user.kiln(&["resize", "web", "--cpus=2", "--memory=256MiB"]);
            wait_until("more memory", || {
                user.inspect("web")["memory"]["size"] == "256MiB"
            });
        },
        ..PLAIN
    },
    // An image that contains the writes of the guest.
    Device {
        fields: &["disks"],
        options: |user| vec![format!("--disk=id=data,path={}", image(user))],
        change: |user| drop(user.kiln(&["resize", "web", "--disk=data=4MiB"])),
        ..PLAIN
    },
    Device {
        fields: &["disks"],
        options: |user| {
            let overlay = user.directory.join("overlay");
            let files = format!("path={},overlay={}", image(user), overlay.display());
            vec![format!("--disk=id=data,{files}")]
        },
        change: |user| drop(user.kiln(&["resize", "web", "--disk=data=4MiB"])),
        ..PLAIN
    },
    // A disk server, with whose data the VM fills a temporary overlay.
    Device {
        fields: &["disks"],
        options: |user| {
            const CONNECTIONS: usize = 16;
            let socket = user.directory.join("disks.sock");
            let socket = socket.to_str().unwrap();
            // The threads of the server end with the test process.
            drop(serve(socket, &user.directory.join("cache"), CONNECTIONS));
            let overlay = user.directory.display();
            vec![format!(
                "--disk=path={socket},temporary_overlay={overlay},server.image=root"
            )]
        },
        ..PLAIN
    },
    Device {
        fields: &["metadata", "networks"],
        options: |_| {
            let options = ["--net=backend=automatic,reach=dns", "--set=metadata.key=1"];
            options.map(str::to_owned).to_vec()
        },
        change: |user| {
            user.kiln(&["update", "web", "--net=reach=internet"]);
            user.kiln(&["update", "web", "--set=metadata.key=2"]);
        },
        ..PLAIN
    },
    // A network card that the kernel of the host serves.
    Device {
        fields: &["networks"],
        options: |_| vec!["--net=tap=tap0,vhost=true".to_owned()],
        migration: &["--net=net0=tap1"],
        ..PLAIN
    },
    Device {
        fields: &["pmem"],
        options: |user| vec![format!("--pmem={}", image(user))],
        ..PLAIN
    },
    Device {
        fields: &["shares"],
        options: |user| {
            let shared = user.directory.join("shared");
            fs::create_dir(&shared).unwrap();
            vec![format!("--share={}", shared.display())]
        },
        script: WRITE_ROUNDS,
        ..PLAIN
    },
    Device {
        fields: &["vsock"],
        options: |_| vec!["--vsock=cid=5".to_owned()],
        script: COUNT_WITH_AGENT,
        ..PLAIN
    },
];

/// The other fields of the VM spec.
const OTHER_FIELDS: &[&str] = &[
    // Every VM has them.
    "boot",
    "io",
    "lifecycle",
    "name",
    "serial",
    // The groups have the same rate limits as the root disk.
    "rate_limits",
    // They need a device of the host and the program of a back end. The tests of `kiln-vmm` for
    // both devices use the filter of this module.
    "host_devices",
    "vhost_user",
];

/// The state of a VM after an operation.
#[derive(Clone, Copy)]
enum StateAfter {
    /// The VM with this name runs, and its guest prints output.
    Runs(&'static str),
    /// The VM with this name is paused.
    IsPaused(&'static str),
    /// The function of the operation has checked the state.
    IsChecked,
}

/// The test of an operation.
struct Trial {
    /// The ID of the operation in the documentation of the API.
    operation: &'static str,
    /// The field of the spec without which the operation is refused.
    needs: Option<&'static str>,
    /// Runs the operation.
    run: fn(&Subject),
    /// The state of the VM afterwards.
    state: StateAfter,
}

/// The defaults of a trial.
const TRIAL: Trial = Trial {
    operation: "",
    needs: None,
    run: |_| {},
    state: StateAfter::Runs("web"),
};

/// A VM under test.
struct Subject<'user> {
    user: &'user User,
    device: &'user Device,
    /// The snapshot from which the VM was restored.
    origin: Option<PathBuf>,
    /// The directory for the snapshot of this VM, which does not exist yet.
    snapshot: PathBuf,
}

impl Subject<'_> {
    /// Returns a client of the process of the VM.
    fn client(&self) -> Client {
        let client = Client::new(self.user.directory.join("kiln/web/api.sock"));
        client.with_timeout(Duration::from_secs(180))
    }

    /// Checks that the VM still exists in this state.
    fn check(&self, state: StateAfter) {
        match state {
            StateAfter::Runs(name) => {
                self.user.wait_for_state(name, "running");
                let output = || self.user.kiln(&["logs", name]);
                let before = output();
                wait_until("more output", || output() != before);
            }
            StateAfter::IsPaused(name) => {
                self.user.wait_for_state(name, "paused");
            }
            StateAfter::IsChecked => {}
        }
    }
}

/// The operations, in the order of their execution.
const TRIALS: &[Trial] = &[
    Trial {
        operation: "getVersion",
        run: |vm| {
            vm.client().version().unwrap();
            send_invalid_request(vm);
        },
        ..TRIAL
    },
    Trial {
        operation: "listVms",
        run: |vm| assert_eq!(vm.client().vms().unwrap().len(), 1),
        ..TRIAL
    },
    Trial {
        operation: "getVm",
        run: |vm| drop(vm.client().vm("web").unwrap()),
        ..TRIAL
    },
    Trial {
        operation: "getMetrics",
        run: |vm| drop(vm.client().metrics().unwrap()),
        ..TRIAL
    },
    Trial {
        operation: "recordWorkingSet",
        run: |vm| {
            // Only a restored VM has a working set.
            if let Some(origin) = &vm.origin {
                let origin = origin.to_str().unwrap();
                vm.user.kiln(&["snapshot", "record", "web", origin]);
            }
        },
        ..TRIAL
    },
    Trial {
        operation: "updateVm",
        run: |vm| {
            for change in [
                r#"disks.disk0.rate_limit={"bandwidth":"50MiB"}"#,
                "serial.rate_limit.bandwidth=1MiB",
                r#"lifecycle.deadline={"after_ms":3600000,"action":"pause"}"#,
                "lifecycle.deadline={}",
            ] {
                vm.user.kiln(&["update", "web", &format!("--set={change}")]);
            }
            (vm.device.change)(vm.user);
        },
        ..TRIAL
    },
    Trial {
        operation: "getBalloon",
        needs: Some("balloon"),
        run: |vm| _ = vm.client().balloon("web").unwrap(),
        ..TRIAL
    },
    Trial {
        operation: "reclaimMemory",
        needs: Some("balloon"),
        run: |vm| _ = vm.client().reclaim_memory("web").unwrap(),
        ..TRIAL
    },
    Trial {
        operation: "connectToGuest",
        needs: Some("vsock"),
        run: |vm| {
            let command = ["exec", "--wait=60", "web", "--", "busybox", "true"];
            vm.user.kiln(&command);
        },
        ..TRIAL
    },
    Trial {
        operation: "attachConsole",
        run: |vm| {
            let mut console = vm.client().console("web").unwrap();
            console.write_all(b"\n").unwrap();
            // The guest prints output continuously.
            console.read_exact(&mut [0]).unwrap();
        },
        ..TRIAL
    },
    Trial {
        operation: "attachDebugger",
        run: |vm| {
            let mut debugger = vm.client().debugger("web").unwrap();
            // The command asks for the reason of the stop.
            debugger.write_all(b"$?#3f").unwrap();
            debugger.read_exact(&mut [0]).unwrap();
        },
        ..TRIAL
    },
    Trial {
        operation: "followVm",
        run: |vm| {
            let mut events = vm.client().events("web", None).unwrap();
            events.next().unwrap().unwrap();
        },
        ..TRIAL
    },
    Trial {
        operation: "pauseVm",
        run: |vm| drop(vm.client().pause("web").unwrap()),
        state: StateAfter::IsPaused("web"),
        ..TRIAL
    },
    Trial {
        operation: "resumeVm",
        run: |vm| drop(vm.client().resume("web").unwrap()),
        ..TRIAL
    },
    Trial {
        operation: "createDump",
        run: |vm| {
            let dump = vm.user.directory.join("dump");
            // The command prints a warning, because the memory has no description of the kernel.
            let outcome = vm.user.try_kiln(&["dump", "web", dump.to_str().unwrap()]);
            assert_eq!(outcome.code, Some(0), "{outcome:?}");
            fs::remove_file(dump).unwrap();
        },
        ..TRIAL
    },
    Trial {
        operation: "createSnapshot",
        run: |vm| {
            let snapshot = vm.snapshot.to_str().unwrap();
            vm.user.kiln(&["snapshot", "create", "web", snapshot]);
        },
        ..TRIAL
    },
    Trial {
        operation: "shutDownVm",
        run: |vm| drop(vm.client().shut_down("web").unwrap()),
        // The guest agent can shut down the guest.
        state: StateAfter::IsChecked,
        ..TRIAL
    },
    Trial {
        operation: "stopVm",
        run: |vm| {
            vm.user.kiln(&["stop", "--force", "web"]);
            let reason = vm.user.inspect("web")["stop"]["reason"].take();
            assert!(reason == "killed" || reason == "powered-off", "{reason}");
        },
        state: StateAfter::IsChecked,
        ..TRIAL
    },
    Trial {
        operation: "startVm",
        run: |vm| drop(vm.user.kiln(&["start", "web"])),
        ..TRIAL
    },
    Trial {
        operation: "migrateVm",
        run: |vm| {
            wait_for_vm(vm.user, "moved");
            let migrate = [&["migrate"], vm.device.migration, &["web", "moved"]].concat();
            assert_eq!(vm.user.kiln(&migrate), "moved\n");
        },
        state: StateAfter::Runs("moved"),
        ..TRIAL
    },
    Trial {
        operation: "deleteVm",
        run: |vm| {
            vm.user.kiln(&["rm", "--force", "moved"]);
            vm.user.expect_no_vms();
        },
        state: StateAfter::IsChecked,
        ..TRIAL
    },
];

/// The operations without a trial of their own.
const OTHER_OPERATIONS: &[&str] = &[
    // Each VM of this module is created, and `migrateVm` needs a process that receives it.
    "createVm",
    "receiveVm",
    // The response is constant.
    "getOpenApi",
    // They need `lifecycle.forkable`.
    "forkVm",
    "mergeUnlistedLayers",
    "useMergedLayer",
    // They need `lifecycle.hotplug`.
    "addDisk",
    "addHostDevice",
    "addNetwork",
    "addPmem",
    "addShare",
    "addVhostUser",
    "removeDisk",
    "removeHostDevice",
    "removeNetwork",
    "removePmem",
    "removeShare",
    "removeVhostUser",
];

/// Sends an invalid request, after whose refusal the server reads the rest of it.
fn send_invalid_request(vm: &Subject) {
    let socket = vm.user.directory.join("kiln/web/api.sock");
    let mut client = UnixStream::connect(socket).unwrap();
    client.write_all(b"INVALID\r\n\r\n").unwrap();
    let mut answer = String::new();
    client.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
}

/// Creates an empty disk image, and returns its path.
fn image(user: &User) -> String {
    let path = user.directory.join("image");
    File::create(&path).unwrap().set_len(2 << 20).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
#[ignore = "needs a lab host"]
fn every_operation_is_possible_with_the_narrowest_filter() {
    enter_with_taps(&["tap0", "tap1"]);
    for device in DEVICES {
        let started = Instant::now();
        let user = User::new();
        let options = (device.options)(&user);
        let options: Vec<_> = options.iter().map(String::as_str).collect();
        eprintln!("{options:?}");
        user.run_script_with(&["run", "--detach"], "web", device.script, &options);
        let mut origin: Option<PathBuf> = None;
        for name in ["first", "second"] {
            if let Some(snapshot) = &origin {
                user.kiln(&["snapshot", "restore", snapshot.to_str().unwrap()]);
            }
            let vm = Subject {
                user: &user,
                device,
                origin: origin.take(),
                snapshot: user.directory.join(name),
            };
            vm.check(StateAfter::Runs("web"));
            for trial in TRIALS {
                if trial
                    .needs
                    .is_none_or(|field| device.fields.contains(&field))
                {
                    eprintln!("  {}", trial.operation);
                    (trial.run)(&vm);
                    vm.check(trial.state);
                }
            }
            origin = Some(vm.snapshot);
        }
        eprintln!("  {:?}", started.elapsed());
    }
}

/// Returns the documentation of the API.
fn api() -> Value {
    serde_json::from_str(include_str!("../../../../docs/openapi.json")).unwrap()
}

/// Checks that the entries of a table are the documented ones.
#[track_caller]
fn check_table(mut documented: Vec<&str>, mut entries: Vec<&str>) {
    documented.sort_unstable();
    entries.sort_unstable();
    entries.dedup();
    assert_eq!(entries, documented, "add new entries to a table above");
}

#[test]
fn every_operation_of_the_api_is_in_a_table() {
    let api = api();
    let paths = api["paths"].as_object().unwrap().values();
    let operations = paths.flat_map(|path| path.as_object().unwrap().values());
    let documented = operations.filter_map(|operation| operation["operationId"].as_str());
    let trials = TRIALS.iter().map(|trial| trial.operation);
    let entries = trials.chain(OTHER_OPERATIONS.iter().copied());
    check_table(documented.collect(), entries.collect());
}

#[test]
fn every_field_of_the_spec_is_in_a_table() {
    let api = api();
    let fields = api["components"]["schemas"]["VmSpec"]["properties"].as_object();
    let documented = fields.unwrap().keys().map(String::as_str);
    let of_devices = DEVICES.iter().flat_map(|device| device.fields);
    let entries = of_devices.chain(OTHER_FIELDS).copied();
    check_table(documented.collect(), entries.collect());
}
