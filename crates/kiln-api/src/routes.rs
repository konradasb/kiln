//! Routes of the API.
//!
//! A single table contains every operation. The server looks requests up in it, and the `OpenAPI`
//! document is generated from it.

mod operations;
mod table;

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use kiln_error_codes::ErrorCode;
use kiln_trace::Span;
use kiln_unix_socket::{has_finished, has_hung_up};
use schemars::{Schema, SchemaGenerator};

use crate::event_stream::{self, EventStream};
use crate::http::{Request, Response, malformed};
use crate::server::{MAX_FOLLOWERS, MAX_POSTPONED, Occupancy};
use crate::upgraded_connection::{Line, Protocol};
use crate::{Action, PauseProgress, Problem, Version, VmService, request_span};
use operations::perform;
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

    /// Returns whether the operation pauses the guest before it returns, at least while some of the
    /// guest memory is missing.
    fn pauses_guest(self) -> bool {
        matches!(
            self,
            Self::Act(Action::Pause)
                | Self::Add(_)
                | Self::MergeUnlistedLayers
                | Self::UseMergedLayer
                | Self::Save
                | Self::Dump
                | Self::Migrate
                | Self::Reclaim
                | Self::Fork
                | Self::Upgrade(Protocol::Debugger)
        )
    }

    /// Returns whether the operation has parameters in the body of the request.
    fn takes_body(self) -> bool {
        self.takes_files() || matches!(self, Self::Update | Self::Upgrade(Protocol::Migration))
    }
}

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
    /// Whether the client has cancelled a migration after the release of the VM. The connection
    /// then exists until the outcome is known.
    pub(crate) is_cancelled_too_late: bool,
    /// The span of the request, which ends with the response.
    pub(crate) span: Span,
}

impl AwaitedSnapshot {
    /// Returns whether the client on this connection has cancelled the snapshot, by closing the
    /// connection. For a migration, the end of the sending direction is sufficient, so that the
    /// client learns whether the cancellation was in time.
    pub(crate) fn is_cancelled_by(&self, client: &UnixStream) -> bool {
        has_hung_up(client) || self.response == SnapshotResponse::Vm && has_finished(client)
    }

    /// Returns the outcome of a request whose response follows after the snapshot.
    fn outcome(vm: &str, response: SnapshotResponse) -> Outcome {
        Outcome::AwaitingSnapshot(Self {
            vm: vm.to_owned(),
            response,
            is_cancelled_too_late: false,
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

/// Executes a request. `occupancy` describes the requests of other clients, so that a request which
/// would also occupy its connection for a long time can be refused.
pub(crate) fn answer(
    service: &mut dyn VmService,
    version: &Version,
    request: &Request,
    line: Line<'_>,
    occupancy: Occupancy,
) -> Outcome {
    service.finish_creation();
    let (route, names) = match find(request) {
        Ok(found) => found,
        Err(response) => return Outcome::Answered(response),
    };
    let pauses_guest = route.operation.pauses_guest();
    // The other requests already wait for the pause, so this one would have to wait too.
    if pauses_guest && occupancy.postponed >= MAX_POSTPONED {
        return Outcome::Answered(too_many("requests that wait for a pause", MAX_POSTPONED));
    }
    if route.has_events() && occupancy.followers >= MAX_FOLLOWERS {
        return Outcome::Answered(too_many("event streams", MAX_FOLLOWERS));
    }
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

/// Returns the error response to a request beyond a limit of simultaneous requests.
fn too_many(requests: &str, limit: usize) -> Response {
    let detail = format!("the process of the VM already serves {limit} {requests}");
    Response::problem(&Problem::new(ErrorCode::HostExhausted, detail))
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

#[cfg(test)]
mod tests;
