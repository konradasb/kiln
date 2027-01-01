//! A child of a background VM, from the creation of its directory until its first response.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;

use kiln_api::{HostProcess, NewChild, NewNetwork, NewVsock, Vm, VmState};
use kiln_sdk::fork_files::{OverlayNames, listen, open_vhost_of_child};
use kiln_spec::{NetworkBackend, OnStop, SerialOutput, SerialSpec, VmSpec};

use kiln_vmm::start_user_network;

use super::super::BackgroundVm;
use super::super::open_networks::{create_network, open_tap, user_network};
use super::super::own_resources::KEPT_OUTPUT;
use super::new_overlays::NewOverlays;
use super::{ChildNetworks, ForkOptions};
use crate::failure::{Failure, host_failure};
use crate::runtime_directory::{ChangeLock, Claim, Overlays, UnfinishedFork, VmDirectory};

/// A child whose process does not exist or has not responded yet.
#[derive(Debug)]
pub(super) struct NewVm {
    /// The directory, with the sockets and logs.
    claim: Claim,
    /// The lock that shows other commands that this one still works on the child.
    _change: ChangeLock,
    /// The overlays.
    overlays: NewOverlays,
    /// The position among all children.
    index: usize,
    /// The tap devices and published ports of all children, by the ID of the network card.
    chosen: BTreeMap<String, ChildNetworks>,
    /// The addresses of the guest for connections from the host, by the ID of the network card.
    addresses: BTreeMap<String, Ipv4Addr>,
}

impl NewVm {
    /// Creates the resources of a child of the VM with the spec `parent`. Also returns the
    /// resources to send. `index` is the position of the child among all children.
    pub(super) fn prepare(
        claim: Claim,
        index: usize,
        parent: &VmSpec,
        options: &ForkOptions,
        names: &mut OverlayNames,
    ) -> Result<(Self, NewChild<OwnedFd>), Failure> {
        let directory = claim.directory();
        let change = directory.lock_changes(&|| true)?;
        let mut child = Self {
            _change: change
                .ok_or_else(|| BackgroundVm::new(directory.clone()).removed_meanwhile())?,
            claim,
            overlays: NewOverlays::default(),
            index,
            chosen: options.networks.clone(),
            addresses: BTreeMap::new(),
        };
        let temporary = options.temporary_overlays.as_deref();
        let disks = child.overlays.create(parent, temporary, names)?;
        let mut networks = BTreeMap::new();
        for card in &parent.networks {
            let id = card.id.clone().unwrap_or_default();
            let chosen = options.networks.get(&id);
            let network = match chosen.and_then(|chosen| chosen.tap(index)) {
                Some(tap) => NewNetwork {
                    vhost: open_vhost_of_child(card),
                    ..open_tap(&id, tap, card.queues)?
                },
                // The parent still publishes the ports of the spec.
                None if card.backend == NetworkBackend::User => {
                    let ports = chosen.map_or(&[][..], |chosen| chosen.ports(index));
                    user_network(&id, start_user_network(ports), ports)?
                }
                None => create_network(&id, card)?,
            };
            let address = network.address.map(|address| (id.clone(), address));
            child.addresses.extend(address);
            networks.insert(id, network);
        }
        let directory = child.claim.directory();
        let vsock = parent.vsock.as_ref().map(|_| {
            let socket = directory.vsock_socket();
            Ok::<_, Failure>(NewVsock {
                listener: listen(&socket)?,
                socket,
                cid: None,
            })
        });
        let lock = child.claim.lock().to_file();
        let sent = NewChild {
            name: directory.name().to_owned(),
            listener: listen(&directory.api_socket())?,
            // The process does not read its standard input, which therefore carries the lock, as in
            // every background VM.
            stdin: Some(
                lock.map_err(|error| host_failure("to duplicate a file descriptor", &error))?,
            ),
            stdout: Some(VmDirectory::open_log(&directory.console_log())?.into()),
            keep: Some(parent.serial.keep.unwrap_or(KEPT_OUTPUT)),
            stderr: Some(VmDirectory::open_log(&directory.kiln_log())?.into()),
            networks,
            vsock: vsock.transpose()?,
            disks,
            metadata: None,
        };
        Ok((child, sent))
    }

    /// Returns the VM, for requests to its process.
    pub(super) fn vm(&self) -> BackgroundVm {
        BackgroundVm::new(self.claim.directory().clone())
    }

    /// Writes what the next command needs to list the child if this one is killed. `parent` is the
    /// spec before the fork, and `parent_overlays` are those that may become layers of the child.
    pub(super) fn announce(
        &self,
        parent: &VmSpec,
        parent_overlays: Overlays,
    ) -> Result<(), Failure> {
        let vm = self.describe(None, HostProcess { id: 0 }, parent);
        let fork = UnfinishedFork::Child {
            vm: Box::new(vm),
            parent_overlays,
        };
        self.claim.directory().write_unfinished_fork(&fork)
    }

    /// Records the child. A child that does not respond has no answer.
    pub(super) fn write_down(
        &self,
        answer: Option<&Vm>,
        process: HostProcess,
        parent: &VmSpec,
    ) -> Result<(), Failure> {
        let directory = self.claim.directory();
        directory.write_background_vm(&self.describe(answer, process, parent))?;
        directory.remove_unfinished_fork()
    }

    /// Returns the description of the child. Of `answer`, which is from the untrusted VM process,
    /// this uses only values that cause no action on the host.
    fn describe(&self, answer: Option<&Vm>, process: HostProcess, parent: &VmSpec) -> Vm {
        let directory = self.claim.directory();
        let mut spec = parent.clone();
        spec.name = Some(directory.name().to_owned());
        spec.lifecycle.on_stop = Some(OnStop::Stay);
        if spec.serial.output != SerialOutput::None {
            spec.serial = SerialSpec {
                output: SerialOutput::Terminal,
                path: None,
                keep: Some(spec.serial.keep.unwrap_or(KEPT_OUTPUT)),
                rate_limit: spec.serial.rate_limit,
            };
        }
        for card in &mut spec.networks {
            let chosen = card.id.as_ref().and_then(|id| self.chosen.get(id));
            // The parent still publishes its ports.
            card.ports = chosen.map_or_default(|chosen| chosen.ports(self.index).to_vec());
            card.socket = None;
            card.tap = chosen.and_then(|chosen| chosen.tap(self.index).map(str::to_owned));
        }
        if let Some(vsock) = &mut spec.vsock {
            vsock.socket = Some(directory.vsock_socket());
            let now = answer.and_then(|answer| answer.spec.vsock.as_ref());
            vsock.cid = now.map_or(vsock.cid, |now| now.cid);
        }
        self.overlays.describe(&mut spec);
        Vm {
            name: directory.name().to_owned(),
            state: answer.map_or(VmState::Paused, |answer| answer.state),
            stop: None,
            panicked: false,
            memory: None,
            cpu: None,
            deadline: None,
            process,
            addresses: self.addresses.clone(),
            // Only the process knows the sizes of the disks, like that of the memory.
            disks: BTreeMap::new(),
            lost_writes: BTreeMap::new(),
            spec,
        }
    }

    /// Keeps the child, and returns its name.
    pub(super) fn keep(self) -> String {
        self.overlays.keep();
        self.claim.keep().name().to_owned()
    }

    /// Kills the process of the child, if it exists, and removes the resources of the child.
    ///
    /// If the process does not end, this records and keeps the child instead, so that the user can
    /// remove it later. `process` is the process, if it is known.
    ///
    /// # Errors
    ///
    /// Fails if the process does not end.
    pub(super) fn abandon(
        self,
        process: Option<HostProcess>,
        parent: &VmSpec,
    ) -> Result<(), Failure> {
        let Err(failure) = self.vm().client.delete() else {
            return Ok(());
        };
        let process = process.unwrap_or(HostProcess { id: 0 });
        if let Err(failure) = self.write_down(None, process, parent) {
            log::error!("{}", failure.detail);
        }
        let name = self.keep();
        Err(Failure {
            detail: format!(
                "the process of the child `{name}` does not end: {}",
                failure.detail
            ),
            fix: Some(format!("remove the child with `kiln rm {name}`")),
            ..failure
        })
    }
}
