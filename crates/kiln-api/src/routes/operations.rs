//! Execution of the operations.
//!
//! This module checks what needs no knowledge of the VM: the document in the body, the open files
//! that it refers to, and the paths, which must be absolute. The service does the rest.

use std::os::fd::OwnedFd;
use std::path::Path;

use kiln_error_codes::ErrorCode;
use kiln_spec::UnknownFields;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{AwaitedSnapshot, Device, Operation, Outcome, PathNames, SnapshotResponse};
use crate::event_stream::EventStream;
use crate::http::{Request, Response, malformed};
use crate::upgraded_connection::{Line, Protocol};
use crate::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, CreateDump, CreateForks,
    CreateSnapshot, CreateVm, Creation, MergeUnlistedLayers, MigrateVm, Problem, ReceiveVm,
    RecordWorkingSet, SavedVm, UseMergedLayer, Version, Vm, VmList, VmOrigin, VmService, openapi,
};

/// The body of an operation without parameters. Clients may send `{}`, but no fields, because they
/// would have no effect.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

/// Performs an operation.
pub(super) fn perform(
    service: &mut dyn VmService,
    version: &Version,
    operation: Operation,
    names: PathNames<'_>,
    request: &Request,
    line: Line<'_>,
) -> Result<Outcome, Box<Problem>> {
    let PathNames {
        vm: name,
        device: id,
    } = names;
    let body = &request.body;
    if !operation.takes_body() && !body.is_empty() {
        let Nothing {} = read(body)?;
    }
    if !line.files.is_empty() && !operation.takes_files() {
        return Err(malformed("the operation does not accept open files"));
    }
    Ok(Outcome::Answered(match operation {
        Operation::List => Response::json(200, &VmList { vms: service.vms() }),
        Operation::Create => create(service, read(body)?, line.files)?,
        Operation::Read => {
            let vm = service.vms().into_iter().find(|vm| vm.name == name);
            Response::json(200, &vm.ok_or_else(|| Problem::no_vm(name))?)
        }
        Operation::Update => Response::json(200, &service.update(name, read(body)?)?),
        Operation::Add(device) => created(&add(service, device, names, body, line.files)?),
        Operation::Remove(device) => Response::json(202, &remove(service, device, names)?),
        Operation::MergeUnlistedLayers => {
            let request: MergeUnlistedLayers = read(body)?;
            service.merge_unlisted_layers(name, id, request.file(line.files)?)?;
            return Ok(AwaitedSnapshot::outcome(
                name,
                SnapshotResponse::Description,
            ));
        }
        Operation::UseMergedLayer => {
            let merged: UseMergedLayer = read(body)?;
            require_absolute(&merged.path, || "/path".to_owned())?;
            Response::json(
                200,
                &service.use_merged_layer(name, id, merged.files(line.files)?)?,
            )
        }
        Operation::ReadBalloon => Response::json(200, &service.balloon(name)?),
        Operation::Reclaim => Response::json(200, &service.reclaim_memory(name)?),
        Operation::Delete => {
            service.delete(name)?;
            Response::empty(204)
        }
        Operation::Act(action) => Response::json(200, &service.act(name, action)?),
        Operation::Save => {
            let request: CreateSnapshot = read(body)?;
            service.save(name, request.target(line.stream, line.files)?)?;
            return Ok(AwaitedSnapshot::outcome(name, request.response()));
        }
        Operation::Dump => {
            let request: CreateDump = read(body)?;
            service.dump(name, request.target(line.stream, line.files)?)?;
            return Ok(AwaitedSnapshot::outcome(name, request.response()));
        }
        Operation::Migrate => {
            let request: MigrateVm = read(body)?;
            service.migrate(name, request.target(line.files)?)?;
            return Ok(AwaitedSnapshot::outcome(name, SnapshotResponse::Vm));
        }
        Operation::Record => {
            let request: RecordWorkingSet = read(body)?;
            let file = request.file(line.files)?;
            Response::json(
                201,
                &service.record_working_set(name, &request.snapshot, file)?,
            )
        }
        Operation::Fork => {
            let request: CreateForks = read(body)?;
            for (pointer, path) in request.paths() {
                require_absolute(path, || pointer)?;
            }
            let forks = service.fork(name, request.files(line.files)?, version)?;
            Response::json(201, &forks)
        }
        Operation::Upgrade(protocol) => return upgrade(service, name, protocol, request, line),
        Operation::Follow => {
            let log = service.events(name)?;
            // The process of a deleted VM still serves its last events. A client that has all of
            // them would otherwise receive an empty stream, and could not detect the deletion.
            if log.is_closed() && log.after(request.last_event_id).is_none() {
                return Err(Problem::no_vm(name));
            }
            return Ok(Outcome::Following(EventStream {
                vm: name.to_owned(),
                last_id: request.last_event_id,
            }));
        }
        Operation::Metrics => Response::text(200, kiln_metrics::CONTENT_TYPE, service.metrics()),
        Operation::Version => Response::json(200, version),
        Operation::Describe => Response::json(200, &openapi::document()),
    }))
}

/// Switches a connection to another protocol, and hands it over to the service.
fn upgrade(
    service: &mut dyn VmService,
    name: &str,
    protocol: Protocol,
    request: &Request,
    line: Line<'_>,
) -> Result<Outcome, Box<Problem>> {
    let protocol_name = protocol.name();
    if !request.wants_upgrade_to(protocol_name) {
        let detail = "this request requires a protocol upgrade";
        let fix = format!("send `Connection: Upgrade` and `Upgrade: {protocol_name}`");
        let problem = Problem::new(ErrorCode::UpgradeRequired, detail).with_fix(Some(fix));
        let response = Response::problem(&problem).with_header("Upgrade", protocol_name);
        return Ok(Outcome::Answered(response));
    }
    // The body is checked before the connection changes its protocol. It has no fields if the
    // protocol is another one.
    let arrival = arrival(&request.body)?;
    let connection = line.upgrade(protocol).map_err(|error| {
        let detail = format!("cannot duplicate the connection: {error}");
        Box::new(Problem::new(ErrorCode::HostExhausted, detail))
    })?;
    let may_send_early = matches!(protocol, Protocol::Console | Protocol::Debugger);
    if !may_send_early && !connection.input.is_empty() {
        return Err(malformed(
            "the client must wait for the response before it sends data",
        ));
    }
    match protocol {
        Protocol::Console => service.attach_console(name, connection)?,
        Protocol::Debugger => service.attach_debugger(name, connection)?,
        Protocol::Vsock => service.connect_to_guest(name, connection)?,
        Protocol::Migration => service.receive(arrival, connection)?,
    }
    Ok(Outcome::HandedOver)
}

/// Reads and checks a request to receive a VM.
fn arrival(body: &[u8]) -> Result<ReceiveVm, Box<Problem>> {
    if body.is_empty() {
        return Ok(ReceiveVm::default());
    }
    let request: ReceiveVm = read(body)?;
    let paths = request.overrides.require_absolute_paths();
    paths.map_err(|error| Box::new(Problem::of_spec(&error, "/overrides")))?;
    // The VM would otherwise be refused only after the copy of its memory.
    if let Some(number) = request.overrides.descriptors().first() {
        let detail = format!("a migration cannot use the open file /dev/fd/{number}");
        let problem = Problem::new(ErrorCode::DescriptorNotPassed, detail);
        let fix = "use a path at the destination";
        return Err(Box::new(problem.with_fix(Some(fix.to_owned()))));
    }
    Ok(request)
}

/// Checks that a path, which is at `pointer` in the request, is absolute.
fn require_absolute(path: &Path, pointer: impl FnOnce() -> String) -> Result<(), Box<Problem>> {
    if path.is_absolute() {
        return Ok(());
    }
    let detail = format!("the path {} must be absolute", path.display());
    Err(Problem::invalid_value(pointer(), detail))
}

/// Checks that all paths in a request to restore a VM are absolute, and that its open files replace
/// those of the snapshots.
fn check_paths(saved: &SavedVm) -> Result<(), Box<Problem>> {
    let SavedVm {
        path,
        parents,
        files: _,
        overrides,
        memory,
        disk_server,
        clock: _,
    } = saved;
    require_absolute(path, || "/snapshot/path".to_owned())?;
    for (index, parent) in parents.iter().enumerate() {
        require_absolute(parent, || format!("/snapshot/parents/{index}"))?;
    }
    saved.check_replaced_files()?;
    let within = |pointer| move |error| Box::new(Problem::of_spec(&error, pointer));
    let paths = overrides.require_absolute_paths();
    paths.map_err(within("/snapshot/overrides"))?;
    let origin = memory.origin().map(drop);
    let checked = origin.and_then(|()| memory.require_absolute_paths());
    checked.map_err(within("/snapshot/memory"))?;
    let Some(server) = disk_server else {
        return Ok(());
    };
    let checked = server
        .check()
        .and_then(|()| server.require_absolute_paths());
    checked.map_err(within("/snapshot/disk_server"))
}

/// Adds a device to a VM. `files` arrived with the request.
fn add(
    service: &mut dyn VmService,
    device: Device,
    names: PathNames<'_>,
    body: &[u8],
    files: Vec<OwnedFd>,
) -> Result<Creation, Box<Problem>> {
    let PathNames { vm, device: id } = names;
    match device {
        Device::Disk => {
            let disk: AddDisk = read(body)?;
            service.add_disk(vm, disk.files(id, files)?)
        }
        Device::Network => {
            let network: AddNetwork = read(body)?;
            service.add_network(vm, network.files(id, files)?)
        }
        Device::Share => {
            let share: AddShare = read(body)?;
            require_absolute(&share.share.path, || "/share/path".to_owned())?;
            service.add_share(vm, share.files(id, files)?)
        }
        Device::VhostUser => {
            let device: AddVhostUser = read(body)?;
            let socket = &device.vhost_user.socket;
            require_absolute(socket, || "/vhost_user/socket".to_owned())?;
            service.add_vhost_user(vm, device.files(id, files)?)
        }
        Device::Pmem => {
            let device: AddPmem = read(body)?;
            require_absolute(&device.pmem.path, || "/pmem/path".to_owned())?;
            service.add_pmem(vm, device.files(id, files)?)
        }
        Device::Host => {
            let device: AddHostDevice = read(body)?;
            service.add_host_device(vm, device.files(id, files)?)
        }
    }
}

/// Requests the guest to release a device.
fn remove(
    service: &mut dyn VmService,
    device: Device,
    names: PathNames<'_>,
) -> Result<Vm, Box<Problem>> {
    let PathNames { vm, device: id } = names;
    match device {
        Device::Disk => service.remove_disk(vm, id),
        Device::Network => service.remove_network(vm, id),
        Device::Share => service.remove_share(vm, id),
        Device::VhostUser => service.remove_vhost_user(vm, id),
        Device::Pmem => service.remove_pmem(vm, id),
        Device::Host => service.remove_host_device(vm, id),
    }
}

/// Returns the response to the creation of a device.
fn created(creation: &Creation) -> Response {
    match creation {
        Creation::New(vm) => Response::json(201, vm),
        Creation::Existing(vm) => Response::json(200, vm),
    }
}

/// Creates a VM. `files` arrived with the request.
fn create(
    service: &mut dyn VmService,
    mut request: CreateVm,
    files: Vec<OwnedFd>,
) -> Result<Response, Box<Problem>> {
    if let VmOrigin::Snapshot(saved) = &request.origin {
        check_paths(saved)?;
    }
    let files = request.check_files(files)?;
    Ok(match service.create(request, files)? {
        Creation::New(vm) => {
            let location = format!("/v1/vms/{}", vm.name);
            Response::json(201, &vm).with_header("Location", location)
        }
        Creation::Existing(vm) => Response::json(200, &vm),
    })
}

/// Parses the body of a request.
pub(super) fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, Box<Problem>> {
    let document = kiln_spec::read_json(body, UnknownFields::Refuse);
    document.map_err(|error| Box::new(Problem::of_spec(&error, "")))
}
