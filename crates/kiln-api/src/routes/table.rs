//! The table of all operations.

use schemars::{JsonSchema, Schema, SchemaGenerator};

use super::{Answer, Device, Operation, Route, SchemaOf};
use crate::dumps::DUMP_CONTENT_TYPE;
use crate::snapshots::STREAM_CONTENT_TYPE;
use crate::upgraded_connection::Protocol;
use crate::{
    Action, AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, BalloonStatus,
    CreateDump, CreateForks, CreateSnapshot, CreateVm, Dump, Event, Forks, LayerCounts,
    MergeUnlistedLayers, MigrateVm, ReceiveVm, ReclaimedMemory, RecordWorkingSet, Snapshot,
    UpdateVm, UseMergedLayer, Version, Vm, VmList, WorkingSet,
};

/// All operations of the API.
pub(crate) const ROUTES: &[Route] = &[
    Route {
        method: "GET",
        path: "/v1/vms",
        operation: Operation::List,
        id: "listVms",
        summary: "List VMs",
        description: "Returns the VM of this process, if there is one. A process has at most one \
                      VM.",
        body: None,
        answers: &[Answer::new(200, "The VMs", schema_of::<VmList>)],
    },
    Route {
        method: "POST",
        path: "/v1/vms",
        operation: Operation::Create,
        id: "createVm",
        summary: "Create a VM",
        description: "Creates a VM from a complete spec or from a snapshot, and starts it if \
                      `start` is true. A VM restored from a snapshot is paused until it is \
                      started. The request is idempotent: if the VM exists and the request is \
                      the same, the response is the existing VM.",
        body: Some(schema_of::<CreateVm>),
        answers: &[
            Answer::new(201, "The new VM", schema_of::<Vm>),
            Answer::new(200, "The existing VM", schema_of::<Vm>),
        ],
    },
    Route {
        method: "POST",
        path: "/v1/migrations",
        operation: Operation::Upgrade(Protocol::Migration),
        id: "receiveVm",
        summary: "Receive a VM from another process",
        description: "Prepares a process without a VM for the arrival of one. The request must \
                      have the headers `Connection: Upgrade` and `Upgrade: kiln-migration`. After \
                      the response, the connection carries the VM. The client then sends the open \
                      connection to the source, in the request `migrateVm`. Until the VM has \
                      arrived, this process answers no other requests. If the migration fails, the \
                      source reports the reason. This process then still has no VM, or it exits if \
                      the failure was in the last step.",
        body: Some(schema_of::<ReceiveVm>),
        answers: &[Answer {
            status: 101,
            description: "The connection uses the migration protocol",
            body: None,
            content_type: None,
        }],
    },
    Route {
        method: "POST",
        path: "/v1/vms/{vm}/migrations",
        operation: Operation::Migrate,
        id: "migrateVm",
        summary: "Migrate a VM to another process",
        description: "Moves the VM to another Kiln process, usually on another host. The guest \
                      runs while its memory is copied, except for a short pause at the end, and \
                      then continues at the destination. The client makes the connection with the \
                      request `receiveVm` at the destination, and sends it with this request. \
                      Disks must be on storage that both hosts share, except overlays that are \
                      copied: each `temporary_overlay`, and those of the disks in \
                      `copy_overlays`. The response follows when the VM belongs to the \
                      destination. This VM is then `stopped` with the reason `migrated`. If the \
                      migration fails or the client disconnects early, the guest continues to run \
                      here.",
        body: Some(schema_of::<MigrateVm>),
        answers: &[Answer::new(200, "The stopped VM", schema_of::<Vm>)],
    },
    Route {
        method: "GET",
        path: "/v1/vms/{vm}",
        operation: Operation::Read,
        id: "getVm",
        summary: "Get a VM",
        description: "Returns the state of the VM, and its spec with all defaults filled in.",
        body: None,
        answers: &[Answer::new(200, "The VM", schema_of::<Vm>)],
    },
    Route {
        method: "PATCH",
        path: "/v1/vms/{vm}",
        operation: Operation::Update,
        id: "updateVm",
        summary: "Change a running VM",
        description: "Changes the fields in the request and leaves all others as they are. The \
                      VM's spec has the new values from then on, also in snapshots and after a \
                      restart. Disk sizes are not in the spec, because a disk is as large as its \
                      file or block device. Disks are resized one after the other. If one \
                      fails, all changes before it remain. The deadline changes last, so a failed \
                      request does not extend it. It can also change while the VM is stopped. The \
                      request is idempotent, but the time to a deadline counts from the last \
                      request.",
        body: Some(schema_of::<UpdateVm>),
        answers: &[Answer::new(200, "The VM", schema_of::<Vm>)],
    },
    Route {
        method: "PUT",
        path: "/v1/vms/{vm}/disks/{id}",
        operation: Operation::Add(Device::Disk),
        id: "addDisk",
        summary: "Add a disk to a running VM",
        description: "The guest detects the disk without a rescan. The client opens the files of \
                      the disk and sends them with the request, so this is not possible over a \
                      network. The VM must be running or paused, and needs `lifecycle.hotplug` in \
                      its spec, which contains the disk from then on. The request is idempotent: if \
                      the VM already has the same disk, the response is the VM.",
        body: Some(schema_of::<AddDisk>),
        answers: NEW_DEVICE,
    },
    Route {
        method: "DELETE",
        path: "/v1/vms/{vm}/disks/{id}",
        operation: Operation::Remove(Device::Disk),
        id: "removeDisk",
        summary: "Remove a disk from a running VM",
        description: "Requests the guest to release the disk, and does not wait for the guest, \
                      which may take its time. The event `disk-removed` reports the end, after \
                      which the spec no longer contains the disk. A repeated request notifies the \
                      guest again. A reboot of the guest completes the removal too.",
        body: None,
        answers: LEAVING_DEVICE,
    },
    Route {
        method: "POST",
        path: "/v1/vms/{vm}/disks/{id}/unlisted-layers",
        operation: Operation::MergeUnlistedLayers,
        id: "mergeUnlistedLayers",
        summary: "Merge the layers of a disk that its spec does not contain",
        description: "After a fork, a temporary overlay becomes a layer without a path, and only \
                      the processes of the parent and its children can read it. The same applies \
                      to the layers from a snapshot below a temporary overlay. This request merges \
                      all such layers of a disk into a file. The client sends the open file with \
                      the request, so this is not possible over a network. Then `useMergedLayer` \
                      can replace the layers, after a merge with the `layers` in the spec, if \
                      there are any. The VM must be running or paused, and needs \
                      `lifecycle.forkable` in its spec. The guest is paused briefly at the start, \
                      and runs during the merge. Forks and snapshots are not possible in the \
                      meantime. If the client disconnects early, the VM stops or the guest \
                      reboots, the merge ends, and the content of the file is unusable.",
        body: Some(schema_of::<MergeUnlistedLayers>),
        answers: &[Answer::new(
            201,
            "The numbers of the layers",
            schema_of::<LayerCounts>,
        )],
    },
    Route {
        method: "PUT",
        path: "/v1/vms/{vm}/disks/{id}/merged-layer",
        operation: Operation::UseMergedLayer,
        id: "useMergedLayer",
        summary: "Replace the lowest layers of a disk with a merged layer",
        description: "Each fork can add a layer to a disk, and a disk has at most 16. The client \
                      merges the lowest layers into a new file, which `kiln disk merge` also does, \
                      and sends the open file with the request, so this is not possible over a \
                      network. The content of the disk stays the same. The VM must be running or \
                      paused, and needs `lifecycle.forkable` in its spec, which contains the merged \
                      layer from then on. The guest is paused during the replacement. Children and \
                      snapshots of the VM may still use the original layers. The file can also \
                      contain layers without a path, see `mergeUnlistedLayers`. The request is \
                      idempotent: if the merged layer is already the lowest one, the response is \
                      the VM.",
        body: Some(schema_of::<UseMergedLayer>),
        answers: &[Answer::new(200, "The VM", schema_of::<Vm>)],
    },
    Route {
        method: "PUT",
        path: "/v1/vms/{vm}/networks/{id}",
        operation: Operation::Add(Device::Network),
        id: "addNetwork",
        summary: "Add a network card to a running VM",
        description: "The guest detects the card without a rescan, but has to configure its \
                      address itself. The client creates the network and sends the open files with \
                      the request, so this is not possible over a network. The VM must be running or \
                      paused, and needs `lifecycle.hotplug` in its spec, which contains the card \
                      from then on. The request is idempotent: if the VM already has the same card, \
                      the response is the VM.",
        body: Some(schema_of::<AddNetwork>),
        answers: NEW_DEVICE,
    },
    Route {
        method: "DELETE",
        path: "/v1/vms/{vm}/networks/{id}",
        operation: Operation::Remove(Device::Network),
        id: "removeNetwork",
        summary: "Remove a network card from a running VM",
        description: "Requests the guest to release the network card, and does not wait for the \
                      guest, which may take its time. The event `network-removed` reports the end, \
                      after which the spec no longer contains the card. A repeated request notifies \
                      the guest again. A reboot of the guest completes the removal too.",
        body: None,
        answers: LEAVING_DEVICE,
    },
    Route {
        method: "PUT",
        path: "/v1/vms/{vm}/shares/{id}",
        operation: Operation::Add(Device::Share),
        id: "addShare",
        summary: "Add a shared directory to a running VM",
        description: "The guest detects the device without a rescan, but has to mount the directory \
                      by its tag, which is the ID in the path. The client opens the directory and \
                      sends it with the request, so this is not possible over a network. The VM must \
                      be running or paused, and needs `lifecycle.hotplug` in its spec, which \
                      contains the share from then on. The request is idempotent: if the VM already \
                      has the same share, the response is the VM.",
        body: Some(schema_of::<AddShare>),
        answers: NEW_DEVICE,
    },
    Route {
        method: "DELETE",
        path: "/v1/vms/{vm}/shares/{id}",
        operation: Operation::Remove(Device::Share),
        id: "removeShare",
        summary: "Remove a shared directory from a running VM",
        description: "Requests the guest to release the shared directory, and does not wait for the \
                      guest, which may take its time. The files on the host remain. The guest should \
                      unmount the directory first. The event `share-removed` reports the end, after \
                      which the spec no longer contains the share. A repeated request notifies the \
                      guest again. A reboot of the guest completes the removal too.",
        body: None,
        answers: LEAVING_DEVICE,
    },
    Route {
        method: "PUT",
        path: "/v1/vms/{vm}/vhost-user/{id}",
        operation: Operation::Add(Device::VhostUser),
        id: "addVhostUser",
        summary: "Add a vhost-user device to a running VM",
        description: "Another process of the host, the back end, implements the device. The client \
                      connects to its socket and sends the connection with the request, so this is \
                      not possible over a network. The VM must be running or paused, and needs \
                      `lifecycle.hotplug` and `memory.shared` in its spec, which contains the \
                      device from then on. The response takes up to 5 s, because Kiln waits for \
                      replies of the back end. The request is idempotent: if the VM already has \
                      the same device, the response is the VM.",
        body: Some(schema_of::<AddVhostUser>),
        answers: NEW_DEVICE,
    },
    Route {
        method: "DELETE",
        path: "/v1/vms/{vm}/vhost-user/{id}",
        operation: Operation::Remove(Device::VhostUser),
        id: "removeVhostUser",
        summary: "Remove a vhost-user device from a running VM",
        description: "Requests the guest to release the vhost-user device, and does not wait for \
                      the guest, which may take its time. The event `vhost-user-removed` reports \
                      the end, after which the spec no longer contains the device, and Kiln has \
                      closed the connection to the back end. A repeated request notifies the \
                      guest again. A reboot of the guest completes the removal too.",
        body: None,
        answers: LEAVING_DEVICE,
    },
    Route {
        method: "PUT",
        path: "/v1/vms/{vm}/pmem/{id}",
        operation: Operation::Add(Device::Pmem),
        id: "addPmem",
        summary: "Add a pmem device to a running VM",
        description: "The guest detects the device without a rescan, but has to mount its file \
                      system itself. The client opens the image and sends it with the request, so \
                      this is not possible over a network. The VM must be running or paused, and \
                      needs `lifecycle.hotplug` in its spec, which contains the device from then \
                      on. The request is idempotent: if the VM already has the same device, the \
                      response is the VM.",
        body: Some(schema_of::<AddPmem>),
        answers: NEW_DEVICE,
    },
    Route {
        method: "DELETE",
        path: "/v1/vms/{vm}/pmem/{id}",
        operation: Operation::Remove(Device::Pmem),
        id: "removePmem",
        summary: "Remove a pmem device from a running VM",
        description: "Requests the guest to release the pmem device, and does not wait for the \
                      guest, which may take its time. The image on the host remains. The guest \
                      should unmount the file system first. The event `pmem-removed` reports the \
                      end, after which the spec no longer contains the device. A repeated request \
                      notifies the guest again. A reboot of the guest completes the removal too.",
        body: None,
        answers: LEAVING_DEVICE,
    },
    Route {
        method: "PUT",
        path: "/v1/vms/{vm}/host-devices/{id}",
        operation: Operation::Add(Device::Host),
        id: "addHostDevice",
        summary: "Add a PCI device of the host to a running VM",
        description: "The guest detects the device without a rescan. The client opens the VFIO files \
                      of the device and sends them with the request, so this is not possible over a \
                      network. The VM must be running or paused, and needs `lifecycle.hotplug` in \
                      its spec, which contains the device from then on. The first such device pins \
                      the whole memory of the guest, and the response arrives afterwards. The \
                      request is idempotent: if the VM already has the same device, the response is \
                      the VM.",
        body: Some(schema_of::<AddHostDevice>),
        answers: NEW_DEVICE,
    },
    Route {
        method: "DELETE",
        path: "/v1/vms/{vm}/host-devices/{id}",
        operation: Operation::Remove(Device::Host),
        id: "removeHostDevice",
        summary: "Remove a PCI device of the host from a running VM",
        description: "Requests the guest to release the device, and does not wait for the guest, \
                      which may take its time. The event `host-device-removed` reports the end, \
                      after which the spec no longer contains the device, and the host can use it \
                      again. A repeated request notifies the guest again. A reboot of the guest \
                      completes the removal too.",
        body: None,
        answers: LEAVING_DEVICE,
    },
    Route {
        method: "GET",
        path: "/v1/vms/{vm}/balloon",
        operation: Operation::ReadBalloon,
        id: "getBalloon",
        summary: "Get the balloon of a VM",
        description: "Returns how much memory the guest has given up to the balloon. Kiln asks a \
                      running guest for its memory statistics, and waits at most 100 ms for \
                      them.",
        body: None,
        answers: &[Answer::new(200, "The balloon", schema_of::<BalloonStatus>)],
    },
    Route {
        method: "POST",
        path: "/v1/vms/{vm}/balloon/reclaim",
        operation: Operation::Reclaim,
        id: "reclaimMemory",
        summary: "Reclaim the free memory of a guest",
        description: "The guest reports all of its free memory, and the host discards it, so \
                      that a subsequent snapshot, fork or idle VM needs less. The guest is \
                      paused while the host discards memory, and receives new memory on demand. \
                      The VM must be running and have a balloon. Nothing is reclaimed if the \
                      guest's driver does not support free page hinting. The guest has one \
                      second to report its memory.",
        body: None,
        answers: &[Answer::new(
            200,
            "The amount of reclaimed memory",
            schema_of::<ReclaimedMemory>,
        )],
    },
    Route {
        method: "DELETE",
        path: "/v1/vms/{vm}",
        operation: Operation::Delete,
        id: "deleteVm",
        summary: "Delete a VM",
        description: "Kills the VM if it is running, and removes it. The process then exits.",
        body: None,
        answers: &[Answer {
            status: 204,
            description: "The VM has been removed",
            body: None,
            content_type: None,
        }],
    },
    action(
        "/v1/vms/{vm}/start",
        Action::Start,
        "startVm",
        "Start a VM",
        "Starts a VM that was created or has stopped. Succeeds if the VM is already running.",
    ),
    action(
        "/v1/vms/{vm}/shutdown",
        Action::ShutDown,
        "shutDownVm",
        "Request a guest shutdown",
        "Presses the power button of the VM, and does not wait for the guest, which may take its \
         time or ignore the request. The VM must be running or stopped.",
    ),
    action(
        "/v1/vms/{vm}/stop",
        Action::Stop,
        "stopVm",
        "Stop a VM immediately",
        "Kills the VM without notifying the guest. The VM still exists afterwards, in the state \
         `stopped`.",
    ),
    action(
        "/v1/vms/{vm}/pause",
        Action::Pause,
        "pauseVm",
        "Pause a VM",
        "Pauses a running VM after its devices have completed the requests in flight. Succeeds \
         if the VM is already paused.",
    ),
    action(
        "/v1/vms/{vm}/resume",
        Action::Resume,
        "resumeVm",
        "Resume a VM",
        "Resumes a paused VM. Succeeds if the VM is already running.",
    ),
    Route {
        method: "POST",
        path: "/v1/vms/{vm}/snapshots",
        operation: Operation::Save,
        id: "createSnapshot",
        summary: "Create a snapshot",
        description: "Saves the VM. The guest runs while its memory and disks are copied, except \
                      for a short pause. The snapshot is of the moment of that pause. The response \
                      follows when the snapshot is on disk. For a stream, the VM is paused until \
                      all of it is written. The client opens the files, or one file for a \
                      stream, and sends them with the request. A client on a network cannot send \
                      files, but a `stream` without `fd` makes the response the stream. If the \
                      client disconnects early, the VM resumes at once, and the written data is \
                      unusable.",
        body: Some(schema_of::<CreateSnapshot>),
        answers: &[
            Answer::new(201, "The snapshot", schema_of::<Snapshot>),
            Answer {
                status: 200,
                description: "The snapshot as a stream, if the request has a `stream` without \
                              `fd`. It ends with the connection, and is complete only if it has \
                              the `end` record of the format",
                body: None,
                content_type: Some(STREAM_CONTENT_TYPE),
            },
        ],
    },
    Route {
        method: "POST",
        path: "/v1/vms/{vm}/dumps",
        operation: Operation::Dump,
        id: "createDump",
        summary: "Write a crash dump",
        description: "Writes the memory and the registers of the guest as an ELF core file, for \
                      debuggers such as `crash` and `drgn`. The VM must be running or paused. The \
                      guest runs while its memory is copied to a file, except for a short pause. \
                      For a stream, the VM is paused until all of it is written. The client opens \
                      the file and sends it with the request. A client on a network cannot send a \
                      file, but a `stream` without `fd` makes the response the dump. If the client \
                      disconnects early, the VM resumes at once, and the written data is unusable. \
                      A dump contains all secrets in the memory of the guest.",
        body: Some(schema_of::<CreateDump>),
        answers: &[
            Answer::new(201, "The dump", schema_of::<Dump>),
            Answer {
                status: 200,
                description: "The dump, if the request has a `stream` without `fd`. It ends with \
                              the connection",
                body: None,
                content_type: Some(DUMP_CONTENT_TYPE),
            },
        ],
    },
    Route {
        method: "POST",
        path: "/v1/vms/{vm}/working-set",
        operation: Operation::Record,
        id: "recordWorkingSet",
        summary: "Record the working set of a restored VM",
        description: "Writes the list of memory that the guest has used since the restore. If \
                      the file is stored as `working-set` in the directory of the snapshot, \
                      later restores have this memory ready when the guest resumes. Send this \
                      request once the guest has performed the task that later VMs are restored \
                      for. The VM keeps running. The client opens the file and sends it with the \
                      request, so this is not possible over a network.",
        body: Some(schema_of::<RecordWorkingSet>),
        answers: &[Answer::new(
            201,
            "The contents of the file",
            schema_of::<WorkingSet>,
        )],
    },
    Route {
        method: "POST",
        path: "/v1/vms/{vm}/forks",
        operation: Operation::Fork,
        id: "forkVm",
        summary: "Fork a VM",
        description: "Creates children that continue from the current instant, with the memory \
                      and disks of the VM, each in a process of its own. The VM is paused for a \
                      few milliseconds. The client creates the resources of the children and \
                      sends the open files with the request, so this is not possible over a \
                      network. The VM needs `lifecycle.forkable` in its spec. If the host \
                      refuses to create a child, its entry has a `problem`, and the other \
                      children are created.",
        body: Some(schema_of::<CreateForks>),
        answers: &[Answer::new(
            201,
            "The VM and its children",
            schema_of::<Forks>,
        )],
    },
    Route {
        method: "GET",
        path: "/v1/vms/{vm}/console",
        operation: Operation::Upgrade(Protocol::Console),
        id: "attachConsole",
        summary: "Attach to the console of a VM",
        description: "The request must have the headers `Connection: Upgrade` and `Upgrade: \
                      kiln-console`. After the response, the connection carries the guest's \
                      output from then on, and input for the guest, both as raw bytes. The \
                      connection closes when the VM stops.",
        body: None,
        answers: &[Answer {
            status: 101,
            description: "The connection carries the console",
            body: None,
            content_type: None,
        }],
    },
    Route {
        method: "GET",
        path: "/v1/vms/{vm}/vsock",
        operation: Operation::Upgrade(Protocol::Vsock),
        id: "connectToGuest",
        summary: "Connect to a program in the guest",
        description: "The request must have the headers `Connection: Upgrade` and `Upgrade: \
                      kiln-vsock`. After the response, the connection is equivalent to one to the \
                      vsock socket of the VM. The client sends `connect PORT` and a line feed. The \
                      reply is the line `connected`, or `refused` with a reason. After `connected`, \
                      the connection carries the data of the client and of the program in the \
                      guest. The reply is delayed until the vsock driver of the guest is active.",
        body: None,
        answers: &[Answer {
            status: 101,
            description: "The connection uses the protocol of the vsock socket",
            body: None,
            content_type: None,
        }],
    },
    Route {
        method: "GET",
        path: "/v1/vms/{vm}/debugger",
        operation: Operation::Upgrade(Protocol::Debugger),
        id: "attachDebugger",
        summary: "Attach a debugger to the guest kernel",
        description: "The request must have the headers `Connection: Upgrade` and `Upgrade: \
                      kiln-debugger`. After the response, the connection carries the remote \
                      protocol of GDB. The VM is paused until the debugger continues it. While the \
                      debugger is attached, the VM cannot be started, resumed, saved, forked or \
                      migrated by other requests. The guest continues when the debugger detaches \
                      or closes the connection. The connection closes when the VM stops.",
        body: None,
        answers: &[Answer {
            status: 101,
            description: "The connection carries the remote protocol of GDB",
            body: None,
            content_type: None,
        }],
    },
    Route {
        method: "GET",
        path: "/v1/vms/{vm}/events",
        operation: Operation::Follow,
        id: "followVm",
        summary: "Follow the events of a VM",
        description: "Returns all events since the VM was created, and then each new event as it \
                      happens, as Server-Sent Events. The data of an event is a JSON document. \
                      Clients must ignore values of `type` that they do not know. A client that \
                      sends `Last-Event-ID` receives only later events. The response ends when \
                      the VM is deleted.",
        body: None,
        answers: &[Answer::new(200, "The events", schema_of::<Event>)],
    },
    Route {
        method: "GET",
        path: "/v1/metrics",
        operation: Operation::Metrics,
        id: "getMetrics",
        summary: "Get metrics",
        description: "Returns metrics in the Prometheus text format, labelled with the name of \
                      the VM, or nothing if there is no VM. `docs/metrics.md` describes each \
                      metric. If the VM has a balloon, Kiln asks the running guest for its \
                      memory statistics, and waits at most 100 ms for them.",
        body: None,
        answers: &[Answer::new(200, "The metrics", any_text)],
    },
    Route {
        method: "GET",
        path: "/v1/version",
        operation: Operation::Version,
        id: "getVersion",
        summary: "Get the version and features",
        description: "Clients should check for the features that they need instead of comparing \
                      versions, because the same version can support less on another host.",
        body: None,
        answers: &[Answer::new(200, "The version", schema_of::<Version>)],
    },
    Route {
        method: "GET",
        path: "/v1/openapi.json",
        operation: Operation::Describe,
        id: "getOpenApi",
        summary: "Get the OpenAPI document",
        description: "Returns the description of the API of this process.",
        body: None,
        answers: &[Answer {
            status: 200,
            description: "The document",
            body: Some(any_document),
            content_type: None,
        }],
    },
];

/// The description of the response to a state change.
const CHANGED_VM: &[Answer] = &[Answer::new(200, "The VM in its new state", schema_of::<Vm>)];

/// The descriptions of the responses to the addition of a device.
const NEW_DEVICE: &[Answer] = &[
    Answer::new(201, "The VM with the new device", schema_of::<Vm>),
    Answer::new(200, "The VM, which already has the device", schema_of::<Vm>),
];

/// The description of the response to the removal of a device.
const LEAVING_DEVICE: &[Answer] = &[Answer::new(
    202,
    "The VM, which has the device until the guest releases it",
    schema_of::<Vm>,
)];

/// Returns the route of a state change. All of these routes have the same form.
const fn action(
    path: &'static str,
    action: Action,
    id: &'static str,
    summary: &'static str,
    description: &'static str,
) -> Route {
    Route {
        method: "POST",
        path,
        operation: Operation::Act(action),
        id,
        summary,
        description,
        body: None,
        answers: CHANGED_VM,
    }
}

impl Answer {
    /// Returns a response with a document.
    const fn new(status: u16, description: &'static str, body: SchemaOf) -> Self {
        Self {
            status,
            description,
            body: Some(body),
            content_type: None,
        }
    }
}

/// Returns the schema of a type.
fn schema_of<T: JsonSchema>(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<T>()
}

/// Returns the schema of a body that is not a document.
fn any_text(_: &mut SchemaGenerator) -> Schema {
    schemars::json_schema!({ "type": "string" })
}

/// Returns the schema of an arbitrary document.
fn any_document(_: &mut SchemaGenerator) -> Schema {
    schemars::json_schema!({ "type": "object" })
}
