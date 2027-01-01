"""A client of the Kiln API."""

import copy
import dataclasses
import http.client
import os
import re
import socket
import ssl
import time
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any, Protocol, TypeVar
from urllib.parse import quote

from . import _dumps, _snapshot_stream, _snapshots
from ._connection import (
    Connection,
    ConnectionToOutcome,
    Deadline,
    check_file_count,
    read_body,
    read_document,
)
from ._created_socket import CreatedSocket
from ._descriptors import descriptors
from ._devices import NewDevice, direct_flag, free_id, has_device, has_share
from ._documents import to_json
from ._event_stream import EventStream
from ._forking import Forking
from ._models import (
    BalloonStatus,
    CreateDump,
    CreateSnapshot,
    CreateVm,
    DiskSpec,
    Dump,
    ErrorCode,
    Event,
    EventType,
    HostDeviceSpec,
    LayerCounts,
    LayerServerSpec,
    MemoryLoad,
    MemorySource,
    MergeUnlistedLayers,
    MigrateVm,
    NetworkSpec,
    PassedFile,
    PmemSpec,
    Problem,
    ReceiveVm,
    ReclaimedMemory,
    RecordWorkingSet,
    SavedClock,
    SavedMemory,
    SavedVm,
    ShareSpec,
    Snapshot,
    SpecOverrides,
    Stop,
    StreamedDump,
    StreamedSnapshot,
    UpdateVm,
    UseMergedLayer,
    Version,
    VhostUserSpec,
    Vm,
    VmList,
    VmSpec,
    VmState,
    WorkingSet,
)
from ._passed_networks import pass_networks
from ._remote import Credentials, RemoteHost, TokenCredentials, relay_connection
from ._vhost import without_unaccepted_vhost
from .agent import Agent
from .errors import (
    ConnectionLostError,
    InvalidResponseError,
    KilnError,
    NotConnectedError,
    NotPossibleRemotelyError,
    ProblemError,
)
from .forks import Child, ChildNetwork, Forks, Overlay
from .guest import INTERVAL, REMOTE_INTERVAL, Vsock, connect_to_port

T = TypeVar("T")

StrPath = str | os.PathLike[str]


_TRACE_CONTEXT = re.compile("[0-9a-f]{2}-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}")


class SupportsFileno(Protocol):
    """An open file, such as a socket or a file object."""

    def fileno(self) -> int:
        """Returns the file descriptor."""


class Client:
    """A client of a Kiln process on this host or on another one.

    Each request uses its own connection, so a client does not need to be closed. A client can be
    used by several threads. :func:`kiln.launch` starts a process, and :meth:`remote` connects to
    another host. The socket of a VM that ``kiln run --detach`` has created is
    ``$XDG_RUNTIME_DIR/kiln/NAME/api.sock`` or ``/run/kiln/NAME/api.sock``.

    If the socket belongs to a user other than root and the current one, its process must have this
    user. The path may contain a symbolic link only if root or the current user controls the link.
    Otherwise requests raise a :class:`NotConnectedError`.

    A request that exceeds the timeout raises a :class:`TimeoutError`. The operation may
    nevertheless have taken effect.
    """

    def __init__(self, socket: StrPath, *, timeout: float | None = None) -> None:
        self.socket: str | None = os.fspath(socket)
        """The path of the socket, or None if the VM is on another host."""
        self.timeout = timeout
        """The time limit for a request in seconds, if there is one."""
        self._target: str | CreatedSocket | RemoteHost = self.socket
        self._headers: dict[str, str] = {}

    @staticmethod
    def remote(
        address: str,
        credentials: Credentials | TokenCredentials,
        *,
        timeout: float | None = None,
    ) -> "Client":
        """Returns the client of a VM on another host.

        ``kiln expose`` serves the VM there, or a gateway that serves several VMs.

        This reads the credentials, but does not connect yet::

            client = kiln.Client.remote("10.0.0.2:7443", kiln.Credentials(
                certificate="client.pem", key="client.key", host_authority="clients.pem",
            ))

        All paths in requests are those of the host of the VM, except for the directory of
        :meth:`snapshot`. A TCP connection cannot carry open files. Requests that need them raise
        a :class:`NotPossibleRemotelyError`: :meth:`fork`, :meth:`migrate`,
        :meth:`record_working_set`, the addition of devices, the merge of disk layers, and paths
        such as ``/dev/fd/5``. If the host refuses the certificate of the client, the first request
        raises a :class:`ConnectionLostError`.

        A gateway can identify its clients by access tokens instead::

            client = kiln.Client.remote("https://gateway.example/team", kiln.TokenCredentials(
                token=Path("/run/secrets/kiln-token").read_text(),
            ))

        The client sends the token with each request, only to this host and only over TLS. It never
        follows a redirection. If the gateway refuses the token, a request raises an
        :class:`AccessDeniedError`. A client keeps its token, so create another client for a new
        one.

        Args:
            address: The host, as a name or an IP address, and the port. A URL with ``https://`` can
                also have a path, which precedes that of the API. Its default port is 443.
            credentials: The certificates and the key, or an access token.
            timeout: The time limit for each request, in seconds.

        """
        client = Client("", timeout=timeout)
        client.socket = None
        client._target = RemoteHost(address, credentials)
        return client

    def with_trace_context(self, traceparent: str) -> "Client":
        """Returns a client for the same process whose requests belong to a trace of OpenTelemetry.

        An invalid value has no effect, as the specification requires. How the ``kiln`` process
        exports its spans is in https://github.com/konradasb/kiln/blob/main/docs/tracing.md.

        Args:
            traceparent: The context of the current span, in the format of the HTTP header
                ``traceparent`` of W3C Trace Context.

        """
        client = copy.copy(self)
        is_valid = _TRACE_CONTEXT.fullmatch(traceparent)
        client._headers = {"traceparent": traceparent} if is_valid else {}
        return client

    def create(self, spec: VmSpec, *, networks: Mapping[str, ChildNetwork] | None = None) -> Vm:
        """Creates a VM without starting it. Each Kiln process runs at most one VM.

        A path such as ``/dev/fd/5``, which is also valid as the ``tap`` of a network card, refers
        to file descriptor 5 of this process. Kiln receives the open file, so it does not need
        permission to open it. A layer of a disk can also be a file in an open directory, such as
        ``/dev/fd/5/base.layer``.

        Args:
            spec: The spec of the VM.
            networks: Networks of :func:`create_networks` with the backend ``automatic``, by the ID
                of the network card. A process in a jail cannot create such a network itself. The VM
                has its own copies of the files, so close the networks afterwards.

        """
        return self._create(CreateVm(spec=spec), descriptors(spec), networks)

    def run(self, spec: VmSpec, *, networks: Mapping[str, ChildNetwork] | None = None) -> Vm:
        """Creates a VM and starts it. The arguments are those of :meth:`create`."""
        return self._create(CreateVm(spec=spec, start=True), descriptors(spec), networks)

    def restore(
        self,
        directory: StrPath,
        *,
        parents: Sequence[StrPath] = (),
        files: Mapping[str, str] | None = None,
        overrides: SpecOverrides | None = None,
        networks: Mapping[str, ChildNetwork] | None = None,
        load: MemoryLoad = MemoryLoad.LAZY,
        memory_server: StrPath | None = None,
        memory_timeout: float | None = None,
        disk_server: LayerServerSpec | None = None,
        clock: SavedClock = SavedClock.CATCH_UP,
        paused: bool = False,
    ) -> Vm:
        """Restores a VM from the snapshot in a directory, in the process of this client.

        The VM has the name and the paths of the saved one, except for those in the overrides. A
        snapshot can be restored any number of times, if each VM has its own overlays, networks and
        sockets.

        Args:
            directory: The path of the snapshot. It can also be a file or a named pipe with a stream
                of :meth:`stream_snapshot`. ``/dev/fd/N`` is an open directory or file of this
                program. A stream must be a full snapshot in which each disk has a temporary
                overlay, and is read to its end before the VM exists.
            parents: The directories of all ancestors of an incremental snapshot, up to a full one,
                in any order. ``/dev/fd/N`` is an open directory of this program.
            files: Open files of this program in place of files of the snapshot and its parents, for
                example if the user of the Kiln process cannot read these. Each key is the path of a
                file in one of the directories, such as ``/snapshots/web/memory``, and each value is
                an open file, such as ``/dev/fd/5``. The files must be regular ones that are open
                for reading only. Kiln opens all other files of the snapshots by their paths.
            overrides: The settings that differ from those of the saved VM.
            networks: Networks of :func:`create_networks`, as for :meth:`create`.
            load: When the memory is loaded. With lazy loading, the guest runs immediately, and the
                snapshot must stay unchanged during the lifetime of the VM.
            memory_server: The socket of a memory server, from which to load the memory.
                ``/dev/fd/N`` is an open connection of this program to the server. The directory
                then needs only the file ``state``.
            memory_timeout: The time limit in seconds for the memory server to deliver a page that
                the guest waits for. The default is one minute. After that, the VM is killed.
            disk_server: A disk server, from which to read the disks in the snapshot and its parents
                on demand. The directories then need not contain the files of the disks. The file of
                the disk ``root`` in the snapshot ``ID`` is the image ``ID/disk-root``. The VM and
                its later snapshots need these images as long as they exist.
            clock: Whether the clock of the guest includes the time since the snapshot.
            paused: Whether the VM stays paused until :meth:`resume` is called.

        """
        memory = SavedMemory(load=load)
        if memory_server is not None:
            memory.source = MemorySource.SERVER
            memory.socket = os.path.abspath(memory_server)
        if memory_timeout is not None:
            memory.timeout_ms = round(memory_timeout * 1000)
        if disk_server is not None:
            disk_server = dataclasses.replace(
                disk_server, socket=os.path.abspath(disk_server.socket)
            )
        overrides = overrides or SpecOverrides()
        saved = SavedVm(
            path=os.path.abspath(directory),
            parents=[os.path.abspath(parent) for parent in parents],
            files={os.path.abspath(path): file for path, file in (files or {}).items()},
            memory=memory,
            disk_server=disk_server,
            overrides=overrides,
            clock=clock,
        )
        request = CreateVm(snapshot=saved, start=not paused)
        return self._create(request, descriptors(saved), networks)

    def _create(
        self, request: CreateVm, files: Sequence[int], networks: Mapping[str, ChildNetwork] | None
    ) -> Vm:
        request.networks, files = pass_networks(networks or {}, files)
        return self._post("/v1/vms", Vm, request, files)

    def vms(self) -> list[Vm]:
        """Returns all VMs of the process, which are at most one."""
        return self._ask("GET", "/v1/vms", VmList).vms

    def vm(self, name: str) -> Vm:
        """Returns the VM with this name."""
        return self._ask("GET", _path(name), Vm)

    def start(self, name: str) -> Vm:
        """Starts a new or stopped VM."""
        return self._post(_path(name, "start"), Vm)

    def shutdown(self, name: str) -> Vm:
        """Presses the ACPI power button of a VM.

        The guest may take its time or ignore the request. :meth:`wait` waits until the VM has
        stopped.
        """
        return self._post(_path(name, "shutdown"), Vm)

    def stop(self, name: str) -> Vm:
        """Kills a VM immediately, without a shutdown of the guest. The VM can be started again."""
        return self._post(_path(name, "stop"), Vm)

    def pause(self, name: str) -> Vm:
        """Pauses a running VM. Its devices complete outstanding requests."""
        return self._post(_path(name, "pause"), Vm)

    def resume(self, name: str) -> Vm:
        """Resumes a paused VM."""
        return self._post(_path(name, "resume"), Vm)

    def update(self, name: str, update: UpdateVm) -> Vm:
        """Changes the settings of a VM. Missing settings stay unchanged.

        Only the deadline of a stopped VM can change.
        """
        return self._ask("PATCH", _path(name), Vm, to_json(update))

    def balloon(self, name: str) -> BalloonStatus:
        """Returns the state of the balloon of a VM, with memory statistics of the guest."""
        return self._ask("GET", _path(name, "balloon"), BalloonStatus)

    def reclaim_memory(self, name: str) -> str:
        """Reclaims all free memory of a guest, for example before a snapshot or a fork.

        Returns the amount of host memory that was freed, such as ``"412MiB"``. It is ``"0B"`` if
        the driver of the guest has no free page hinting. The guest must be running and have a
        balloon.
        """
        return self._post(_path(name, "balloon", "reclaim"), ReclaimedMemory).size

    def delete(self, name: str) -> None:
        """Kills and removes a VM. Its process then exits."""
        with self._connect() as connection:
            connection.request("DELETE", _path(name), {}, b"", ())

    def version(self) -> Version:
        """Returns the version of Kiln and its features on this host.

        Prefer a feature check, such as ``"fork" in client.version().features``, to a comparison of
        versions, because the features also depend on the host.
        """
        return self._ask("GET", "/v1/version", Version)

    def metrics(self) -> str:
        """Returns the metrics of the VMs in the text format of Prometheus.

        https://github.com/konradasb/kiln/blob/main/docs/metrics.md describes them.
        """
        with self._connect() as connection:
            content = read_body(connection.request("GET", "/v1/metrics", {}, b"", ()))
        try:
            return content.decode()
        except UnicodeDecodeError as error:
            raise InvalidResponseError(f"the metrics are not text: {error}") from error

    def events(self, name: str, *, after: int = 0, timeout: float | None = None) -> Iterator[Event]:
        """Returns the past events of a VM, followed by new ones as they occur.

        It skips all events up to the ``id`` in ``after``. After the timeout, in seconds, it raises
        a :class:`TimeoutError`. The timeout of the client applies only until the server responds.

        If the server or a gateway closes the connection, the iterator connects again, and continues
        after the last event. It ends when the VM is deleted or its process has ended. It raises an
        exception after five failed attempts to connect within a few seconds, or at once if another
        attempt cannot succeed.

        A gateway on another host may close each connection, or refuse it, once the VM has no
        process. If all five attempts fail and the last one fails in this way, the iterator ends
        without an exception.

        A server with too many event streams refuses another one with
        :attr:`ErrorCode.HOST_EXHAUSTED`. The first request is then repeated up to four times within
        two seconds. All its other errors are raised at once.
        """

        def connect(last: int, deadline: Deadline) -> tuple[Connection, http.client.HTTPResponse]:
            headers = {"Last-Event-ID": str(last)} if last else {}
            connection = Connection(self._target, deadline, self._headers)
            try:
                path = _path(name, "events")
                return connection, connection.request("GET", path, headers, b"", ())
            except BaseException:
                connection.close()
                raise

        is_remote = self.socket is None
        limit = Deadline(timeout)
        yield from EventStream(connect, after, limit, self.timeout, is_remote=is_remote)

    def wait(self, name: str, *, timeout: float | None = None) -> Stop:
        """Waits until a VM has stopped, and returns the reason."""
        limit = Deadline(timeout)
        for event in self.events(name, timeout=timeout):
            if event.type not in (EventType.STOPPED, EventType.MISSED):
                continue
            # The VM may have been started again since then.
            try:
                vm = self._vm_after_stop(name, limit)
            except (NotConnectedError, ConnectionLostError):
                # With ``on_stop = exit``, the process ends too.
                if event.stop is None:
                    raise
                return event.stop
            if vm.state == VmState.STOPPED and vm.stop is not None:
                return vm.stop
        raise ConnectionLostError("the VM no longer exists")

    def _vm_after_stop(self, name: str, limit: Deadline) -> Vm:
        """Returns a VM whose process may be ending."""
        try:
            return self._ask("GET", _path(name), Vm, limit=limit)
        except ConnectionLostError:
            # The process may have ended after the kernel accepted the connection. If so, the second
            # request cannot connect. For a remote VM, it can lose the connection too, because the
            # gateway accepts connections without the process.
            return self._ask("GET", _path(name), Vm, limit=limit)

    def console(self, name: str) -> socket.socket:
        """Connects to the console of a VM.

        The socket receives the output of the guest from now on, and sends input to the guest. The
        connection ends when the VM stops.
        """
        return _socket_of(self._upgrade(self._connect(), _path(name, "console"), "kiln-console"))

    def debugger(self, name: str) -> socket.socket:
        """Attaches a debugger to the kernel of a guest.

        The socket carries the remote protocol of GDB, which
        https://github.com/konradasb/kiln/blob/main/docs/debugging.md describes. The VM is paused
        until the debugger continues it. After the end of the connection, the guest continues,
        unless the VM was paused before. The timeout of the client applies only until this method
        returns.

        If the VM already has a debugger, this raises a :class:`ProblemError` with
        :attr:`ErrorCode.DEBUGGER_ATTACHED`.
        """
        return _socket_of(self._upgrade(self._connect(), _path(name, "debugger"), "kiln-debugger"))

    def connect_to_guest(
        self, name: str, port: int, *, timeout: float | None = None
    ) -> socket.socket:
        """Connects to a vsock port of a guest, like :func:`kiln.connect_to_guest`.

        The VM can be on another host, because the connection uses the API instead of the vsock
        socket. For a remote VM, a shutdown of the writing half of the socket closes the
        connection.
        """
        return connect_to_port(self._vsock(name), port, timeout)

    def agent(self, name: str, *, patience: float = 10) -> Agent:
        """Returns a client of the agent in a guest, which can be on another host.

        This does not connect yet.

        Args:
            name: The name of the VM.
            patience: The time limit in seconds for the agent to start, for example in a guest that
                is still booting.

        """
        return Agent._of(self._vsock(name), patience)

    def _vsock(self, name: str) -> Vsock:
        """Returns the access to the vsock of a guest through the API."""

        def connect(deadline: Deadline) -> Connection:
            connection = Connection(self._target, deadline, self._headers)
            return self._upgrade(connection, _path(name, "vsock"), "kiln-vsock")

        return connect

    def _upgrade(
        self,
        connection: Connection,
        path: str,
        protocol: str,
        method: str = "GET",
        body: bytes = b"",
    ) -> Connection:
        """Switches a connection to another protocol, and closes it after an error."""
        try:
            headers = {"Connection": "Upgrade", "Upgrade": protocol}
            response = connection.request(method, path, headers, body, ())
            if response.status != 101:
                raise InvalidResponseError(f"the response does not switch to {protocol}")
        except BaseException:
            connection.close()
            raise
        return connection

    def snapshot(
        self,
        name: str,
        directory: StrPath,
        *,
        changes_since: str | None = None,
        with_disks: bool = False,
    ) -> Snapshot:
        """Saves a VM to a new directory. :meth:`restore` restores it in another process.

        The guest runs while its memory and disks are copied, except for a short pause, and the
        snapshot contains the state at that pause. This method returns when the snapshot is on disk.

        This program creates the files and passes them to the process of the VM, which can therefore
        belong to another user or have no access to files. The files are removed after an error. A
        snapshot contains all secrets of the guest, so only this user can read it.

        An exception in this thread, such as ``KeyboardInterrupt`` after Ctrl-C, cancels the
        snapshot. No files remain, and a VM that was paused for the snapshot resumes at once.

        The directory is always on the host of this program, even if the VM is on another host. A
        remote VM is paused until all data has arrived.

        Args:
            name: The name of the VM.
            directory: The path of the snapshot, which must not exist.
            changes_since: The ID of the parent of an incremental snapshot, which contains only the
                changes since then. It must be the last snapshot of the VM, or the one that the VM
                was restored from if there is no later one. An incremental snapshot has a shorter
                pause. It requires ``memory.track_changes``.
            with_disks: Whether to include the guest's writes to all disks with an overlay. The
                snapshot can then be restored while the original VM continues to run. By default, it
                contains only disks with a temporary overlay, which would otherwise be lost.

        """
        disks = _snapshots.disks_to_save(self.vm(name), with_disks=with_disks)
        if self.socket is None:
            with self._connect() as connection:
                response = self._request_stream(connection, name, changes_since, disks)
                return _snapshot_stream.store(response, directory)
        # Each disk has a file, and so have the state and the memory.
        check_file_count(2 + len(disks))
        with _snapshots.NewSnapshot(directory, disks, changes_since) as new:
            snapshot = self._post(_path(name, "snapshots"), Snapshot, new.request, new.files)
            new.keep()
            return snapshot

    def stream_snapshot(
        self,
        name: str,
        output: int | SupportsFileno,
        *,
        changes_since: str | None = None,
        with_disks: bool = False,
    ) -> Snapshot:
        """Writes a snapshot of a VM to a pipe, a stream socket or a regular file.

        The VM is paused until the output has accepted all of the snapshot, and then resumes if it
        was running. The process of the VM writes to the output directly. The reader can store the
        stream with ``kiln snapshot receive``, or restore it by a path such as ``/dev/fd/5`` with
        :meth:`restore`. If this fails, the stream is incomplete, and both refuse it. A success does
        not mean that the reader has stored the snapshot. If the VM is on another host, this program
        writes to the output.

        Args:
            name: The name of the VM.
            output: The open file, or its descriptor. The caller closes it. A reader sees the end of
                a pipe only after that.
            changes_since: The ID of the parent, as for :meth:`snapshot`.
            with_disks: Whether the snapshot includes all disks with an overlay, as for
                :meth:`snapshot`.

        """
        disks = _snapshots.disks_to_save(self.vm(name), with_disks=with_disks)
        file = output if isinstance(output, int) else output.fileno()
        if self.socket is None:
            with self._connect() as connection:
                response = self._request_stream(connection, name, changes_since, disks)
                return _snapshot_stream.copy(response, file, connection.deadline)
        stream = StreamedSnapshot(fd=0, parent=changes_since, disks=disks)
        path = _path(name, "snapshots")
        return self._post(path, Snapshot, CreateSnapshot(stream=stream), [file])

    def create_dump(self, name: str, path: StrPath) -> Dump:
        """Writes a crash dump of a VM to a new file.

        The dump is an ELF core file with the memory of the guest and the registers of its vCPUs.
        Debuggers such as ``crash`` and ``drgn`` can read it. The guest continues to run while its
        memory is copied, except for a short pause.

        The file is always on the host of this program. A VM on another host is paused until all
        data has arrived. No file remains after an error. The dump contains all secrets in the
        memory of the guest, so only this user can read it.

        Args:
            name: The name of the VM.
            path: The path of the dump, which must not exist.

        """
        path_of_dumps = _path(name, "dumps")
        with _dumps.new_file(path) as file:
            if self.socket is not None:
                request = CreateDump(file=PassedFile(fd=0))
                return self._post(path_of_dumps, Dump, request, [file])
            body = to_json(CreateDump(stream=StreamedDump()))
            with self._connect() as connection:
                response = connection.request("POST", path_of_dumps, {}, body, ())
                return _dumps.store(response, file)

    def record_working_set(self, name: str, directory: StrPath) -> WorkingSet:
        """Records the memory that a VM has accessed since it was restored from a snapshot.

        It adds this working set to the snapshot in the directory, which reduces the startup time of
        later restores. The VM continues to run. One recording is sufficient. Use a VM that was
        restored and has just performed the typical first operations of later VMs.
        """
        self._require_local()
        snapshot = _snapshots.read_id(directory)
        with _snapshots.new_working_set(directory) as file:
            request = RecordWorkingSet(snapshot=snapshot, file=PassedFile(fd=0))
            return self._post(_path(name, "working-set"), WorkingSet, request, [file])

    def fork(
        self,
        name: str,
        children: Sequence[Child],
        *,
        overlays: Mapping[str, Overlay] | None = None,
        paused: bool = False,
    ) -> Forks:
        """Creates clones of a VM, each in its own process, from its current memory and disks.

        The VM is paused for some milliseconds. Its spec requires ``lifecycle.forkable``, and an
        overlay for each writable disk::

            forks = client.fork("web", [
                kiln.Child("web-1", "/run/web-1.sock", vsock="/run/web-1.vsock"),
                kiln.Child("web-2", "/run/web-2.sock", vsock="/run/web-2.vsock"),
            ])

        After an error or a timeout, all children are killed and their files are removed. If the
        host cannot create some of the children, the others exist, and :attr:`ForkedChild.error`
        contains the reason.

        A request can contain 253 open files, which is enough for 60 children with two sockets and
        one overlay each. For more children, pause the VM and fork it several times.

        If the parent has an ``automatic`` or ``user`` network, specify another one for each child.
        :func:`kiln.create_networks` creates them.

        Args:
            name: The name of the VM.
            children: The children to create.
            overlays: The new overlays of the parent, by disk ID. The previous overlay becomes a
                layer that the parent and all children read. The default for a missing disk is the
                same as in :attr:`Child.disks`.
            paused: Whether the children stay paused until :meth:`resume` is called.

        """

        def new_client(socket: str | CreatedSocket, timeout: float | None) -> Client:
            path = socket.path if isinstance(socket, CreatedSocket) else socket
            client = Client(path, timeout=timeout or self.timeout)
            client._target = socket
            return client

        with Forking(
            self._require_local(),
            without_unaccepted_vhost(self.vm(name), self.version),
            children,
            overlays or {},
            new_client,
            paused=paused,
        ) as forking:
            return forking.finish(
                self._post(_path(name, "forks"), forking.answer, forking.request, forking.files)
            )

    def migrate(
        self,
        name: str,
        destination: "Client",
        *,
        overrides: SpecOverrides | None = None,
        max_pause: float | None = None,
        copy_overlays: Sequence[str] = (),
    ) -> Vm:
        """Migrates a VM to the process of another client, and returns the stopped VM.

        The guest runs while its memory is copied, except for a short pause at the end. On success,
        the VM runs at the destination, and this process has a stopped VM with the reason
        :attr:`StopReason.MIGRATED`::

            destination = kiln.Client.remote("10.0.0.3:7443", credentials)
            source.migrate("web", destination)
            source.delete("web")

        The destination can be on another host, but the VM must be on this one. All disks must be on
        storage that both hosts share, except the contents of each ``temporary_overlay`` and of the
        overlays in ``copy_overlays``, which are copied. For a destination on another host, all data
        passes through this program, which must exist until the end.

        A timeout cancels the migration. If it is too late for that, this method waits for the
        outcome for up to 15 seconds, and returns it. Without a response, it raises a
        :class:`ProblemError` with the code :attr:`ErrorCode.MIGRATION_OUTCOME_UNKNOWN`, whose cause
        is the :class:`TimeoutError`.

        After an error, the guest continues to run at the source, except after this code or a
        :class:`ConnectionLostError`. The guest may then run at the destination.

        Args:
            name: The name of the VM.
            destination: The client of a process that has no VM yet.
            overrides: The settings that differ at the destination, such as the paths of sockets.
            max_pause: The maximum pause in seconds for the memory and the copied overlays that
                remain at the end. If Kiln expects a longer pause, the migration fails. The default
                is 0.3.
            copy_overlays: The IDs of the disks whose persistent ``overlay`` is copied. The
                destination creates the files, which must not exist there, and needs only the image
                and the layers of each disk. The files at the source remain, and are outdated. Both
                hosts need a later version than Kiln 1.0.

        """
        self._require_local()
        # This reports a wrong name before the destination waits for a VM.
        self.vm(name)
        request = MigrateVm(connection=PassedFile(fd=0))
        if max_pause is not None:
            request.max_pause_ms = max(1, round(max_pause * 1000))
        if copy_overlays:
            request.copy_overlays = list(copy_overlays)
        with destination._receive(overrides or SpecOverrides()) as connection:
            return self._send_migration(_path(name, "migrations"), request, connection.fileno())

    def _send_migration(self, path: str, request: MigrateVm, file: int) -> Vm:
        """Requests a migration. After a timeout, the result is still that of the migration."""
        deadline = Deadline(self.timeout)
        connection = ConnectionToOutcome(self._target, deadline, self._headers)
        with connection:
            try:
                response = connection.request("POST", path, {}, to_json(request), [file])
                return read_document(response, Vm)
            except (KilnError, TimeoutError) as error:
                if not connection.is_cancelled:
                    raise
                timeout = TimeoutError("the time limit was exceeded")
                if not isinstance(error, ProblemError):
                    raise _unknown_outcome() from timeout
                if error.code != ErrorCode.MIGRATION_INTERRUPTED:
                    raise
                raise timeout from error

    def _receive(self, overrides: SpecOverrides) -> socket.socket:
        """Prepares the process for the arrival of a VM, and returns the connection for it."""
        body = to_json(ReceiveVm(overrides=overrides))
        connection = self._connect()
        return _socket_of(
            self._upgrade(connection, "/v1/migrations", "kiln-migration", "POST", body)
        )

    def add_disk(self, name: str, disk: DiskSpec) -> Vm:
        """Adds a disk to a running VM, and returns the VM.

        The guest detects the disk without a rescan. The spec of the VM requires
        ``lifecycle.hotplug``::

            client.add_disk("web", kiln.DiskSpec(id="data", path="/images/data.img"))

        This method opens the image, and creates the overlay if it does not exist. If the disk has a
        disk server, this method connects to it, and waits for its answer. A disk without an ID gets
        the first free one, such as ``disk1``.
        """
        self._require_local()
        if disk.id is None:
            disk = dataclasses.replace(disk, id=free_id(self.vm(name), "disk"))
        path = _path(name, "disks", disk.id or "")
        with NewDevice() as device:
            may_be_sent = False
            try:
                body = to_json(device.disk(disk))
                with self._connect() as connection:
                    may_be_sent = True
                    response = connection.request("PUT", path, {}, body, device.files)
                    return read_document(response, Vm)
            except BaseException as error:
                # After any other error, the VM may use the overlay.
                may_be_sent = may_be_sent and not isinstance(error, ProblemError)
                raise
            finally:
                if device.overlay:
                    device.overlay.is_used = may_be_sent

    def use_merged_layer(self, name: str, disk: str, count: int, merged: StrPath) -> Vm:
        """Replaces the lowest layers of a disk with one merged layer, and returns the VM.

        The content of the disk stays the same. The spec of the VM requires
        ``lifecycle.forkable``, and the guest is paused during the replacement. The command
        ``kiln disk merge`` creates the file from the lowest layers in the spec, also while the VM
        is running. The file can also contain the layers of :meth:`merge_unlisted_layers`.

        Args:
            name: The name of the VM.
            disk: The ID of the disk.
            count: The number of layers in the file.
            merged: The path of the merged layer.

        """
        self._require_local()
        path = Path(merged).absolute()
        disks = self.vm(name).spec.disks
        flags = next((direct_flag(current) for current in disks if current.id == disk), 0)
        file = os.open(path, os.O_RDONLY | flags)
        try:
            request = UseMergedLayer(count=count, path=str(path), layer=PassedFile(fd=0))
            target = _path(name, "disks", disk, "merged-layer")
            return self._ask("PUT", target, Vm, to_json(request), [file])
        finally:
            os.close(file)

    def merge_unlisted_layers(self, name: str, disk: str, merged: StrPath) -> LayerCounts:
        """Merges the layers of a disk that its spec does not contain into a new file.

        They are former temporary overlays, which have no path, or come from a snapshot below a
        temporary overlay. The spec of the VM requires ``lifecycle.forkable``. The guest is paused
        briefly at the start, and runs during the merge.

        If the spec contains no layers, :meth:`use_merged_layer` can replace the layers with this
        file. Otherwise, merge the file with the layers in the spec first. The command
        ``kiln disk merge --vm`` performs all steps.

        Only this user can read the file. No file remains after an error, or if the disk has no such
        layers.

        Args:
            name: The name of the VM.
            disk: The ID of the disk.
            merged: The path of the merged layer, which must not exist.

        """
        self._require_local()
        with _dumps.new_file(merged) as file:
            request = MergeUnlistedLayers(file=PassedFile(fd=0))
            target = _path(name, "disks", disk, "unlisted-layers")
            counts = self._post(target, LayerCounts, request, [file])
        if counts.unlisted == 0:
            Path(merged).unlink()
        return counts

    def add_network(
        self, name: str, network: NetworkSpec, backend: ChildNetwork | None = None
    ) -> Vm:
        """Adds a network card to a running VM, and returns the VM.

        The guest detects the card without a rescan, but has to configure its address itself. The
        spec of the VM requires ``lifecycle.hotplug``.

        Args:
            name: The name of the VM.
            network: The network card. Without an ID, it gets the first free one, such as ``net1``.
            backend: The device, as for a child of a fork. The default is the ``tap`` of the network
                card, which this method opens. :func:`kiln.create_networks` creates a network for a
                card with another backend.

        """
        self._require_local()
        if network.id is None:
            network = dataclasses.replace(network, id=free_id(self.vm(name), "net"))
        with NewDevice() as device:
            body = to_json(device.network(network, backend))
            path = _path(name, "networks", network.id or "")
            return self._ask("PUT", path, Vm, body, device.files)

    def add_share(self, name: str, share: ShareSpec) -> Vm:
        """Adds a shared directory to a running VM, and returns the VM.

        The guest detects the device without a rescan, and has to mount the directory by its tag.
        The spec of the VM requires ``lifecycle.hotplug``. A share without a tag gets the first free
        one, such as ``share0``.
        """
        self._require_local()
        if share.tag is None:
            share = dataclasses.replace(share, tag=free_id(self.vm(name), "share"))
        with NewDevice() as device:
            body = to_json(device.share(share))
            path = _path(name, "shares", share.tag or "")
            return self._ask("PUT", path, Vm, body, device.files)

    def add_vhost_user(self, name: str, device: VhostUserSpec) -> Vm:
        """Adds a device that another process implements to a running VM, and returns the VM.

        The guest detects the device without a rescan. The back end must already listen at the
        socket. The spec of the VM requires ``lifecycle.hotplug`` and ``memory.shared``. A device
        without an ID gets the first free one, such as ``vhost0``.
        """
        self._require_local()
        if device.id is None:
            device = dataclasses.replace(device, id=free_id(self.vm(name), "vhost"))
        with NewDevice() as new:
            body = to_json(new.vhost_user(device))
            path = _path(name, "vhost-user", device.id or "")
            return self._ask("PUT", path, Vm, body, new.files)

    def add_pmem(self, name: str, device: PmemSpec) -> Vm:
        """Adds a pmem device to a running VM, and returns the VM.

        The guest detects the device without a rescan, and has to mount its file system itself. The
        spec of the VM requires ``lifecycle.hotplug``. A device without an ID gets the first free
        one, such as ``pmem0``.
        """
        self._require_local()
        if device.id is None:
            device = dataclasses.replace(device, id=free_id(self.vm(name), "pmem"))
        with NewDevice() as new:
            body = to_json(new.pmem(device))
            path = _path(name, "pmem", device.id or "")
            return self._ask("PUT", path, Vm, body, new.files)

    def add_host_device(self, name: str, device: HostDeviceSpec) -> Vm:
        """Adds a PCI device of the host to a running VM, and returns the VM.

        The guest detects the device without a rescan. The device must be bound to ``vfio-pci``, and
        the spec of the VM requires ``lifecycle.hotplug``. A device without an ID gets the first
        free one, such as ``host0``.

        The first such device pins the whole memory of the guest, so the call takes longer for a
        larger VM.
        """
        self._require_local()
        if device.id is None:
            device = dataclasses.replace(device, id=free_id(self.vm(name), "host"))
        with NewDevice() as new:
            body = to_json(new.host_device(device))
            path = _path(name, "host-devices", device.id or "")
            return self._ask("PUT", path, Vm, body, new.files)

    def remove_disk(self, name: str, disk: str, *, timeout: float | None = 10) -> None:
        """Requests the guest to release the disk with this ID, and waits until it has done so.

        Unmount the file systems of the disk in the guest first. A guest that is still booting may
        miss the request. After the timeout, in seconds, this raises a :class:`TimeoutError`. The
        request stays in effect, and another call notifies the guest again.

        If the host could not write the last writes of the guest to the overlay of the disk, this
        raises a :class:`ProblemError` with the code ``ErrorCode.HOST_EXHAUSTED``. The guest has
        released the disk in this case.
        """
        self._remove_device(name, "disks", disk, timeout)

    def remove_network(self, name: str, network: str, *, timeout: float | None = 10) -> None:
        """Requests the guest to release a network card, and waits like :meth:`remove_disk`."""
        self._remove_device(name, "networks", network, timeout)

    def remove_share(self, name: str, tag: str, *, timeout: float | None = 10) -> None:
        """Requests the guest to release a shared directory.

        This waits like :meth:`remove_disk`. Unmount the directory in the guest first. The files on
        the host remain.
        """
        self._remove_device(name, "shares", tag, timeout)

    def remove_vhost_user(self, name: str, device: str, *, timeout: float | None = 10) -> None:
        """Requests the guest to release a vhost-user device.

        This waits like :meth:`remove_disk`. Kiln closes the connection to the back end after the
        removal.
        """
        self._remove_device(name, "vhost-user", device, timeout)

    def remove_pmem(self, name: str, device: str, *, timeout: float | None = 10) -> None:
        """Requests the guest to release a pmem device.

        This waits like :meth:`remove_disk`. Unmount the file system in the guest first. The image
        on the host remains.
        """
        self._remove_device(name, "pmem", device, timeout)

    def remove_host_device(self, name: str, device: str, *, timeout: float | None = 10) -> None:
        """Requests the guest to release a PCI device of the host.

        This waits like :meth:`remove_disk`. The host can use the device again afterwards.
        """
        self._remove_device(name, "host-devices", device, timeout)

    def _remove_device(self, name: str, kind: str, device: str, timeout: float | None) -> None:
        vm = self._ask("DELETE", _path(name, kind, device), Vm)
        # A tag can be the same as the ID of another device.
        is_present = has_share if kind == "shares" else has_device
        limit = Deadline(timeout)
        started = time.monotonic()
        while vm.state != VmState.STOPPED and is_present(vm, device):
            if timeout is not None and time.monotonic() - started >= timeout:
                raise TimeoutError(f"the guest has not released {device} within {timeout} s")
            time.sleep(REMOTE_INTERVAL if self.socket is None else INTERVAL)
            vm = self._ask("GET", _path(name), Vm, limit=limit)
        problem = vm.lost_writes.get(device)
        if problem is not None and kind != "shares":
            raise ProblemError(problem)

    def _connect(self, limit: Deadline | None = None) -> Connection:
        """Connects with the time limit of the client, and within the limit of the caller."""
        deadline = (limit or Deadline(None)).at_most(self.timeout)
        return Connection(self._target, deadline, self._headers)

    def _require_local(self) -> str:
        """Returns the socket. A TCP connection cannot carry open files."""
        if self.socket is None:
            raise NotPossibleRemotelyError("a remote VM cannot receive open files")
        return self.socket

    def _request_stream(
        self, connection: Connection, name: str, parent: str | None, disks: list[str]
    ) -> http.client.HTTPResponse:
        """Requests a snapshot as the response."""
        stream = StreamedSnapshot(parent=parent, disks=disks)
        body = to_json(CreateSnapshot(stream=stream))
        return connection.request("POST", _path(name, "snapshots"), {}, body, ())

    def _post(self, path: str, kind: type[T], document: Any = None, files: Sequence[int] = ()) -> T:
        body = b"" if document is None else to_json(document)
        return self._ask("POST", path, kind, body, files)

    def _ask(
        self,
        method: str,
        path: str,
        kind: type[T],
        body: bytes = b"",
        files: Sequence[int] = (),
        *,
        limit: Deadline | None = None,
    ) -> T:
        if files:
            self._require_local()
        with self._connect(limit) as connection:
            return read_document(connection.request(method, path, {}, body, files), kind)


def _unknown_outcome() -> ProblemError:
    """Returns the error for a source that has not responded to the end of the time limit."""
    code = ErrorCode.MIGRATION_OUTCOME_UNKNOWN
    return ProblemError(
        Problem(
            code=code,
            title="The connection ended during the handover of a VM",
            detail="the source did not respond to the cancellation of the migration",
            type=f"https://github.com/konradasb/kiln/blob/main/docs/errors.md#{code.lower()}",
            status=422,
        )
    )


def _socket_of(upgraded: Connection) -> socket.socket:
    """Returns a blocking Unix socket for a connection with another protocol."""
    if isinstance(upgraded.socket, ssl.SSLSocket):
        return relay_connection(upgraded.socket)
    upgraded.socket.settimeout(None)
    return upgraded.socket


def _path(name: str, *rest: str) -> str:
    # Names and IDs are untrusted, and must not become more than one segment of the path.
    return "/".join(["/v1/vms", *(quote(part, safe="") for part in (name, *rest))])
