//! Routes of the API.
//!
//! A single table contains every operation. The server looks requests up in it, and the `OpenAPI`
//! document is generated from it.

mod table;

use std::os::fd::OwnedFd;
use std::path::Path;

use kiln_error_codes::ErrorCode;
use kiln_spec::UnknownFields;
use kiln_trace::Span;
use schemars::{Schema, SchemaGenerator};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::event_stream::{self, EventStream};
use crate::http::{Request, Response, malformed};
use crate::upgraded_connection::{Line, Protocol};
use crate::{
    Action, AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, CreateDump,
    CreateForks, CreateSnapshot, CreateVm, Creation, MergeUnlistedLayers, MigrateVm, PauseProgress,
    Problem, ReceiveVm, RecordWorkingSet, SavedVm, UseMergedLayer, Version, Vm, VmList, VmOrigin,
    VmService, openapi, request_span,
};

pub(crate) use table::ROUTES;

/// An operation of the API.
#[derive(Debug)]
pub(crate) struct Route {
    /// The method.
    pub(crate) method: &'static str,
    /// The path. `{vm}` stands for the name of a VM, and `{id}` for the ID of a device.
    pub(crate) path: &'static str,
    /// The operation.
    operation: Operation,
    /// The operation ID in the `OpenAPI` document, from which client libraries derive function
    /// names.
    pub(crate) id: &'static str,
    /// The summary.
    pub(crate) summary: &'static str,
    /// The description.
    pub(crate) description: &'static str,
    /// The schema of the request body, if there is one.
    pub(crate) body: Option<SchemaOf>,
    /// The successful responses.
    pub(crate) answers: &'static [Answer],
}

impl Route {
    /// Returns whether the response is an event stream.
    pub(crate) fn has_events(&self) -> bool {
        matches!(self.operation, Operation::Follow)
    }

    /// Returns the media type of the successful responses.
    pub(crate) fn content_type(&self) -> &'static str {
        match self.operation {
            Operation::Follow => event_stream::CONTENT_TYPE,
            Operation::Metrics => "text/plain",
            _ => "application/json",
        }
    }
}

/// A successful response.
#[derive(Debug)]
pub(crate) struct Answer {
    /// The status.
    pub(crate) status: u16,
    /// The description.
    pub(crate) description: &'static str,
    /// The schema of the document, if there is one.
    pub(crate) body: Option<SchemaOf>,
    /// The media type if the body is not a JSON document.
    pub(crate) content_type: Option<&'static str>,
}

/// A function that returns the schema of a document.
pub(crate) type SchemaOf = fn(&mut SchemaGenerator) -> Schema;

/// A kind of device that a client can add to a running VM and remove from it.
#[derive(Clone, Copy, Debug)]
enum Device {
    /// A disk.
    Disk,
    /// A network card.
    Network,
    /// A shared directory.
    Share,
    /// A vhost-user device.
    VhostUser,
    /// A pmem device.
    Pmem,
    /// A PCI device of the host.
    Host,
}

/// The operations.
#[derive(Clone, Copy, Debug)]
enum Operation {
    /// Return all VMs.
    List,
    /// Create a VM.
    Create,
    /// Return a VM.
    Read,
    /// Change a running VM.
    Update,
    /// Add a device to a running VM.
    Add(Device),
    /// Remove a device from a running VM.
    Remove(Device),
    /// Merge the layers of a disk that its spec does not contain.
    MergeUnlistedLayers,
    /// Replace the lowest layers of a disk.
    UseMergedLayer,
    /// Return the balloon of a VM.
    ReadBalloon,
    /// Reclaim the free memory of a guest.
    Reclaim,
    /// Kill and remove a VM.
    Delete,
    /// Change the state of a VM.
    Act(Action),
    /// Create a snapshot.
    Save,
    /// Write a crash dump.
    Dump,
    /// Migrate a VM to another process.
    Migrate,
    /// Record the working set of a restored VM.
    Record,
    /// Fork a VM.
    Fork,
    /// Hand the connection over to the console, the vsock or the debugger session of a VM.
    Upgrade(Protocol),
    /// Start an event stream.
    Follow,
    /// Return the metrics.
    Metrics,
    /// Return the version and the features.
    Version,
    /// Return the `OpenAPI` document.
    Describe,
}

impl Operation {
    /// Returns whether a client can send open files with the request.
    fn takes_files(self) -> bool {
        matches!(
            self,
            Self::Create
                | Self::Add(_)
                | Self::MergeUnlistedLayers
                | Self::UseMergedLayer
                | Self::Save
                | Self::Dump
                | Self::Migrate
                | Self::Record
                | Self::Fork
        )
    }

    /// Returns whether the operation pauses the guest before it returns. Other snapshots first copy
    /// the memory of the running guest.
    fn pauses_guest(self, body: &[u8]) -> bool {
        match self {
            Self::Act(Action::Pause)
            | Self::Add(_)
            | Self::MergeUnlistedLayers
            | Self::UseMergedLayer
            | Self::Dump
            | Self::Fork
            | Self::Upgrade(Protocol::Debugger) => true,
            Self::Save => read::<CreateSnapshot>(body)
                .is_ok_and(|request| request.response() == SnapshotResponse::Stream),
            _ => false,
        }
    }

    /// Returns whether the operation has parameters in the body of the request.
    fn takes_body(self) -> bool {
        self.takes_files() || matches!(self, Self::Update | Self::Upgrade(Protocol::Migration))
    }
}

/// The body of an operation without parameters. Clients may send `{}`, but no fields, because they
/// would have no effect.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

/// The names in the path of a request. A name that the route does not have is empty.
#[derive(Clone, Copy, Debug, Default)]
struct PathNames<'path> {
    /// The name of the VM.
    vm: &'path str,
    /// The ID of the device.
    device: &'path str,
}

/// The result of a request.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// The server sends this response.
    Answered(Response),
    /// The service owns the connection now, and sends the response itself.
    HandedOver,
    /// The server sends the response once the snapshot is complete.
    AwaitingSnapshot(AwaitedSnapshot),
    /// The server sends events from now on.
    Following(EventStream),
    /// The server repeats the request later, because the guest cannot be paused yet. These are the
    /// files that arrived with the request.
    Postponed(Vec<OwnedFd>),
}

/// A snapshot in progress.
#[derive(Debug)]
pub(crate) struct AwaitedSnapshot {
    /// The name of the VM.
    pub(crate) vm: String,
    /// The kind of the response.
    pub(crate) response: SnapshotResponse,
    /// The span of the request, which ends with the response.
    pub(crate) span: Span,
}

impl AwaitedSnapshot {
    /// Returns the outcome of a request whose response follows after the snapshot.
    fn outcome(vm: &str, response: SnapshotResponse) -> Outcome {
        Outcome::AwaitingSnapshot(Self {
            vm: vm.to_owned(),
            response,
            span: Span::none(),
        })
    }
}

/// The response to a snapshot request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SnapshotResponse {
    /// The document that describes the snapshot, the crash dump or the merge, after its
    /// completion.
    Description,
    /// The VM, after its migration.
    Vm,
    /// The snapshot itself. The writer thread also sends the head of the response, and the end of
    /// the snapshot closes the connection.
    Stream,
}

/// Executes a request.
pub(crate) fn answer(
    service: &mut dyn VmService,
    version: &Version,
    request: &Request,
    line: Line<'_>,
) -> Outcome {
    service.finish_creation();
    let (route, names) = match find(request) {
        Ok(found) => found,
        Err(response) => return Outcome::Answered(response),
    };
    let pauses_guest = route.operation.pauses_guest(&request.body);
    if pauses_guest && service.begin_pause(names.vm) == PauseProgress::Waiting {
        return Outcome::Postponed(line.files);
    }
    let span = request_span::begin(route.method, route.path, names.vm, request.trace_parent);
    let outcome = {
        let _entered = span.enter();
        perform(service, version, route.operation, names, request, line)
    };
    if pauses_guest {
        service.end_unused_pause(names.vm);
    }
    let outcome = outcome.unwrap_or_else(|problem| Outcome::Answered(Response::problem(&problem)));
    match outcome {
        Outcome::Answered(response) => {
            request_span::end(span, &response);
            Outcome::Answered(response)
        }
        Outcome::AwaitingSnapshot(awaited) => {
            Outcome::AwaitingSnapshot(AwaitedSnapshot { span, ..awaited })
        }
        Outcome::HandedOver | Outcome::Following(_) | Outcome::Postponed(_) => outcome,
    }
}

/// Returns the route of a request and the names in its path. If there is no such route, returns the
/// error response.
fn find(request: &Request) -> Result<(&'static Route, PathNames<'_>), Response> {
    if request.target.contains('?') {
        let problem = malformed("query strings are not supported");
        return Err(Response::problem(&problem));
    }
    let mut routes = ROUTES.iter().filter(|route| route.method == request.method);
    let wanted =
        routes.find_map(|route| Some((route, names_in_path(route.path, &request.target)?)));
    wanted.ok_or_else(|| no_operation(request))
}

/// Returns the error response to a request without an operation.
fn no_operation(request: &Request) -> Response {
    let methods: Vec<_> = ROUTES
        .iter()
        .filter(|route| names_in_path(route.path, &request.target).is_some())
        .map(|route| route.method)
        .collect();
    if methods.is_empty() {
        let detail = format!("unknown path {}", request.target);
        return Response::problem(&Problem::new(ErrorCode::NoSuchPath, detail));
    }
    let methods = methods.join(", ");
    let detail = format!(
        "{} supports {methods}, not {}",
        request.target, request.method
    );
    let problem = Problem::new(ErrorCode::MethodNotAllowed, detail);
    Response::problem(&problem).with_header("Allow", methods)
}

/// Returns the names in a path, or `None` if the path does not match the route.
fn names_in_path<'path>(route: &str, path: &'path str) -> Option<PathNames<'path>> {
    let mut names = PathNames::default();
    let mut steps = path.split('/');
    for expected in route.split('/') {
        let step = steps.next()?;
        let name = match expected {
            "{vm}" => &mut names.vm,
            "{id}" => &mut names.device,
            _ if step == expected => continue,
            _ => return None,
        };
        if step.is_empty() {
            return None;
        }
        *name = step;
    }
    steps.next().is_none().then_some(names)
}

/// Performs an operation.
fn perform(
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
            service.events(name)?;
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
    Ok(request)
}

/// Checks that a path, which is at `pointer` in the request, is absolute.
fn require_absolute(path: &Path, pointer: impl FnOnce() -> String) -> Result<(), Box<Problem>> {
    if path.is_absolute() {
        return Ok(());
    }
    let detail = format!("the path {} must be absolute", path.display());
    Err(Box::new(Problem {
        pointer: Some(pointer()),
        ..Problem::new(ErrorCode::InvalidValue, detail)
    }))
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
fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, Box<Problem>> {
    let document = kiln_spec::read_json(body, UnknownFields::Refuse);
    document.map_err(|error| Box::new(Problem::of_spec(&error, "")))
}

#[cfg(test)]
mod tests;
