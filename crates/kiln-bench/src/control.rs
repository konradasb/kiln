//! Control of a VMM through its API, with the same operations for every VMM.

mod clones;
mod migrations;
mod snapshots;

pub(crate) use clones::SnapshotClone;
pub(crate) use snapshots::TakenSnapshot;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{fs, io, iter, thread};

use serde_json::{Value, json};
use thiserror::Error;

use crate::guest::Launcher;
use crate::http::{ApiError, ApiSocket};
use crate::memory_group::MemoryGroup;
use crate::network_namespace::NetworkNamespace;
use crate::scoped_process::ScopedProcess;
use crate::vmm::{Artifacts, GuestSize, Vmm};
use crate::vsock::CommandServer;

/// The time limit for a response of a guest.
const GUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The time that the host has to complete the start or the end of a process.
const SETTLING_TIME: Duration = Duration::from_millis(100);

/// The vsock CID of the guest.
const GUEST_CID: u32 = 3;

/// The name of the vsock socket in the directory of a VMM.
const VSOCK_SOCKET: &str = "vsock.sock";

/// The name of the VM in Kiln.
const KILN_VM: &str = "guest";

/// Optional devices and features of a guest, in addition to the vsock device and the root disk.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Attachments<'a> {
    /// The file of a second, writable disk.
    pub(crate) data_disk: Option<&'a Path>,
    /// The shared directory.
    pub(crate) share: Option<Share<'a>>,
    /// The tap device of a network interface.
    pub(crate) tap: Option<&'a str>,
    /// The side that serves the queues of the network interface.
    pub(crate) network_server: NetworkServer,
    /// Whether the VMM tracks changes of the guest memory.
    pub(crate) changes: Changes,
}

/// A shared directory.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Share<'a> {
    /// The directory on the host.
    pub(crate) directory: &'a Path,
    /// The vhost-user socket of its file server. Only Cloud Hypervisor uses it.
    pub(crate) server_socket: &'a Path,
}

/// The side that serves the queues of a network interface.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum NetworkServer {
    /// The VMM.
    #[default]
    Vmm,
    /// The host kernel, with vhost-net. Only Kiln supports this. The other VMMs serve the queues
    /// themselves.
    HostKernel,
}

/// Whether a VMM tracks changes of the guest memory.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Changes {
    /// The VMM does not track changes.
    #[default]
    Unknown,
    /// The VMM tracks changes, for incremental snapshots.
    Tracked,
}

/// The error of an operation.
#[derive(Debug, Error)]
pub(crate) enum ControlError {
    /// The VMM could not be started.
    #[error("cannot start {}: {source}", vmm.name())]
    Start {
        /// The VMM.
        vmm: Vmm,
        /// The cause.
        source: io::Error,
    },
    /// A request failed.
    #[error("{}: {source}", vmm.name())]
    Api {
        /// The VMM.
        vmm: Vmm,
        /// The request and the cause.
        source: ApiError,
    },
    /// Cloud Hypervisor does not support incremental snapshots.
    #[error("Cloud Hypervisor does not support incremental snapshots")]
    NoIncrementalSnapshots,
    /// Firecracker does not support live migration.
    #[error("Firecracker does not support live migration")]
    NoMigration,
    /// A snapshot file could not be created.
    #[error("cannot create a snapshot file: {0}")]
    SnapshotFile(#[source] io::Error),
    /// The guest did not answer, or a command in the guest failed.
    #[error("the connection to the guest of {} failed: {source}", vmm.name())]
    Guest {
        /// The VMM.
        vmm: Vmm,
        /// The cause.
        source: io::Error,
    },
}

/// A running VMM with its API. The process is killed on drop.
pub(crate) struct ControlledVmm<'a> {
    /// The VMM.
    vmm: Vmm,
    /// The programs and guest files.
    artifacts: &'a Artifacts,
    /// The API client.
    api: ApiSocket,
    /// The client for commands in the guest.
    guest: CommandServer,
    /// The process, which is killed on drop.
    process: ScopedProcess,
}

impl<'a> ControlledVmm<'a> {
    /// Starts a VMM without a guest. `directory` is for its sockets. A guest from a snapshot
    /// requires the same directory as the saved guest.
    pub(crate) fn start(
        launcher: &'a Launcher,
        vmm: Vmm,
        directory: &Path,
    ) -> Result<Self, ControlError> {
        Self::start_with(launcher, vmm, directory, |command| command)
    }

    /// Like [`Self::start`], with the fastest devices of the VMM.
    pub(crate) fn start_with_fast_devices(
        launcher: &'a Launcher,
        vmm: Vmm,
        directory: &Path,
    ) -> Result<Self, ControlError> {
        Self::start_with(launcher, vmm, directory, |mut command| {
            vmm.hasten_devices(&mut command);
            command
        })
    }

    /// Like [`Self::start_with_fast_devices`], with the VMM in a network namespace.
    pub(crate) fn start_in(
        launcher: &'a Launcher,
        vmm: Vmm,
        directory: &Path,
        namespace: &NetworkNamespace,
    ) -> Result<Self, ControlError> {
        Self::start_with(launcher, vmm, directory, |mut command| {
            vmm.hasten_devices(&mut command);
            namespace.entering(&command)
        })
    }

    /// Like [`Self::start`], with the VMM in `group`, which must outlive it.
    pub(crate) fn start_in_group(
        launcher: &'a Launcher,
        vmm: Vmm,
        directory: &Path,
        group: &MemoryGroup,
    ) -> Result<Self, ControlError> {
        Self::start_with(launcher, vmm, directory, |command| group.joining(&command))
    }

    /// Starts a VMM with its command after a modification by `adapt`, which must not change the path of
    /// the API socket on the host.
    pub(crate) fn start_with(
        launcher: &'a Launcher,
        vmm: Vmm,
        directory: &Path,
        adapt: impl FnOnce(Command) -> Command,
    ) -> Result<Self, ControlError> {
        let failed = |source| ControlError::Start { vmm, source };
        let (api, vsock) = (directory.join("api.sock"), directory.join(VSOCK_SOCKET));
        // A killed VMM leaves its sockets behind, and the next VMM could not listen on them. Cloud
        // Hypervisor also holds a lock on a file next to its API socket.
        for file in [&api, &vsock, &directory.join("api.sock.lock")] {
            remove_if_present(file).map_err(failed)?;
        }
        let process = launcher.serve(vmm, &api, adapt).map_err(failed)?;
        let api = ApiSocket::connect(&api).map_err(|source| ControlError::Api { vmm, source })?;
        Ok(Self {
            vmm,
            artifacts: launcher.artifacts(),
            api,
            guest: CommandServer { vmm, socket: vsock },
            process,
        })
    }

    /// Creates a guest without starting it. The guest always has a vsock device and a root disk.
    pub(crate) fn create(
        &self,
        size: GuestSize,
        attachments: Attachments<'_>,
    ) -> Result<(), ControlError> {
        match self.vmm {
            Vmm::Kiln => self.create_in_kiln(size, attachments),
            Vmm::Firecracker => self.create_in_firecracker(size, attachments),
            Vmm::CloudHypervisor => self.create_in_cloud_hypervisor(size, attachments),
        }
    }

    /// Creates a guest in Kiln, with a single request.
    fn create_in_kiln(
        &self,
        size: GuestSize,
        attachments: Attachments<'_>,
    ) -> Result<(), ControlError> {
        let root = json!({ "path": self.artifacts.root_filesystem(), "read_only": true });
        let data = attachments.data_disk.map(|path| json!({ "path": path }));
        let disks: Vec<Value> = iter::once(root).chain(data).collect();
        let networks: Vec<Value> = attachments
            .tap
            .map(|tap| {
                let vhost = attachments.network_server == NetworkServer::HostKernel;
                json!({ "tap": tap, "vhost": vhost })
            })
            .into_iter()
            .collect();
        let shares: Vec<Value> = attachments
            .share
            .map(|share| json!({ "path": share.directory }))
            .into_iter()
            .collect();
        let spec = json!({
            "name": KILN_VM,
            "boot": { "kernel": self.artifacts.kernel(), "arguments": self.vmm.kernel_arguments() },
            "cpu": { "count": size.vcpus },
            "memory": {
                "size": size.kiln_memory(),
                "track_changes": attachments.changes == Changes::Tracked,
            },
            "disks": disks,
            "networks": networks,
            "shares": shares,
            "vsock": { "cid": GUEST_CID, "socket": self.guest.socket },
            // The other VMMs write the console to their standard output, which is redirected to the
            // same file.
            "serial": { "output": "file", "path": "/dev/null" },
        });
        self.request("POST", "/v1/vms", Some(&json!({ "spec": spec })))
    }

    /// Requests an action on the VM of Kiln.
    fn act_in_kiln(&self, action: &str) -> Result<(), ControlError> {
        self.request("POST", &format!("/v1/vms/{KILN_VM}/{action}"), None)
    }

    /// Creates a guest in Firecracker, with a request for each device.
    fn create_in_firecracker(
        &self,
        size: GuestSize,
        attachments: Attachments<'_>,
    ) -> Result<(), ControlError> {
        self.put("/boot-source", &self.artifacts.firecracker_boot_source())?;
        let mut machine = size.firecracker_machine();
        machine["track_dirty_pages"] = json!(attachments.changes == Changes::Tracked);
        self.put("/machine-config", &machine)?;
        self.put("/drives/root", &self.artifacts.firecracker_drive())?;
        if let Some(path) = attachments.data_disk {
            self.put(
                "/drives/data",
                &json!({
                    "drive_id": "data",
                    "path_on_host": path,
                    "is_root_device": false,
                    "is_read_only": false,
                }),
            )?;
        }
        if let Some(tap) = attachments.tap {
            self.put(
                "/network-interfaces/eth0",
                &json!({ "iface_id": "eth0", "host_dev_name": tap }),
            )?;
        }
        self.put(
            "/vsock",
            &json!({ "guest_cid": GUEST_CID, "uds_path": self.guest.socket }),
        )
    }

    /// Creates a guest in Cloud Hypervisor, with a single request.
    fn create_in_cloud_hypervisor(
        &self,
        size: GuestSize,
        attachments: Attachments<'_>,
    ) -> Result<(), ControlError> {
        let root = json!({
            "path": self.artifacts.root_filesystem(),
            "readonly": true,
            "image_type": "Raw",
        });
        let data = attachments
            .data_disk
            .map(|path| json!({ "path": path, "image_type": "Raw" }));
        let disks: Vec<Value> = iter::once(root).chain(data).collect();
        // Firecracker always offers these offloads. Cloud Hypervisor requires explicit options.
        let networks: Vec<Value> = attachments
            .tap
            .map(|tap| {
                json!({
                    "tap": tap,
                    "offload_tso": true,
                    "offload_ufo": true,
                    "offload_csum": true,
                })
            })
            .into_iter()
            .collect();
        let shares: Vec<Value> = attachments
            .share
            .map(|share| json!({ "tag": "share0", "socket": share.server_socket }))
            .into_iter()
            .collect();
        self.put(
            "/api/v1/vm.create",
            &json!({
                "payload": { "kernel": self.artifacts.kernel(), "cmdline": self.vmm.kernel_arguments() },
                "disks": disks,
                "net": networks,
                "fs": shares,
                "cpus": { "boot_vcpus": size.vcpus, "max_vcpus": size.vcpus },
                "memory": {
                    "size": u64::from(size.memory_mib) << 20,
                    // The file server accesses the guest memory.
                    "shared": attachments.share.is_some(),
                },
                "serial": { "mode": "Tty" },
                "console": { "mode": "Off" },
                "vsock": { "cid": GUEST_CID, "socket": self.guest.socket },
            }),
        )
    }

    /// Starts the created guest.
    pub(crate) fn boot(&self) -> Result<(), ControlError> {
        match self.vmm {
            Vmm::Kiln => self.act_in_kiln("start"),
            Vmm::Firecracker => self.put("/actions", &json!({ "action_type": "InstanceStart" })),
            Vmm::CloudHypervisor => self.command("/api/v1/vm.boot"),
        }
    }

    /// Returns the directory of the VMM under `/proc`.
    pub(crate) fn process_directory(&self) -> PathBuf {
        PathBuf::from(format!("/proc/{}", self.process.id()))
    }

    /// Pauses the vCPUs of the guest.
    pub(crate) fn pause(&self) -> Result<(), ControlError> {
        match self.vmm {
            Vmm::Kiln => self.act_in_kiln("pause"),
            Vmm::Firecracker => self.request("PATCH", "/vm", Some(&json!({ "state": "Paused" }))),
            Vmm::CloudHypervisor => self.command("/api/v1/vm.pause"),
        }
    }

    /// Resumes the vCPUs of the guest.
    pub(crate) fn resume(&self) -> Result<(), ControlError> {
        match self.vmm {
            Vmm::Kiln => self.act_in_kiln("resume"),
            Vmm::Firecracker => self.request("PATCH", "/vm", Some(&json!({ "state": "Resumed" }))),
            Vmm::CloudHypervisor => self.command("/api/v1/vm.resume"),
        }
    }

    /// Waits until the guest answers on vsock.
    pub(crate) fn wait_for_guest(&self) -> Result<(), ControlError> {
        self.guest
            .wait(GUEST_TIMEOUT)
            .map_err(|source| ControlError::Guest {
                vmm: self.vmm,
                source,
            })
    }

    /// Pings the guest until `is_over` is set, and returns the longest time between two answers.
    pub(crate) fn longest_silence(
        &self,
        is_over: impl Fn() -> bool,
    ) -> Result<Duration, ControlError> {
        self.guest
            .longest_silence(GUEST_TIMEOUT, is_over)
            .map_err(|source| ControlError::Guest {
                vmm: self.vmm,
                source,
            })
    }

    /// Runs a shell command in the guest and returns its output.
    pub(crate) fn run_in_guest(
        &self,
        command: &str,
        timeout: Duration,
    ) -> Result<String, ControlError> {
        self.guest
            .run(command, timeout)
            .map_err(|source| ControlError::Guest {
                vmm: self.vmm,
                source,
            })
    }

    /// Sends a `PUT` request with a body.
    fn put(&self, path: &str, body: &Value) -> Result<(), ControlError> {
        self.request("PUT", path, Some(body))
    }

    /// Sends a `PUT` request without a body.
    fn command(&self, path: &str) -> Result<(), ControlError> {
        self.request("PUT", path, None)
    }

    /// Sends a request.
    fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(), ControlError> {
        self.api
            .request(method, path, body)
            .map(|_| ())
            .map_err(|source| ControlError::Api {
                vmm: self.vmm,
                source,
            })
    }
}

/// Waits until the host has completed the start or the end of a process, which would otherwise slow
/// down the next request.
pub(crate) fn settle() {
    thread::sleep(SETTLING_TIME);
}

/// Removes a file, if it exists.
fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
