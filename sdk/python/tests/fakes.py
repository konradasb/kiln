"""A fake Kiln process and a fake agent, whose responses the tests choose."""

import contextlib
import errno
import json
import os
import shutil
import socket
import ssl
import struct
import tempfile
import threading
import unittest
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from kiln import Agent, AgentError, BootSpec, Client, VmSpec
from kiln._connection import Connection, Deadline
from kiln._messages import Kind, receive, send

NOT_FOUND = {
    "type": "https://x/errors.md#kiln-e0302",
    "title": "There is no such VM",
    "status": 404,
    "code": "KILN-E0302",
    "detail": "There is no VM `web`.",
    "fix": "Look.",
}

LARGE_SPEC = VmSpec(name="web", boot=BootSpec(kernel="a" * (2 << 20)))
"""A spec that does not fit into the buffers of a connection."""

TOO_LARGE = json.dumps({**NOT_FOUND, "status": 413, "code": "KILN-E0704"}).encode()


def connection_of(connected: socket.socket, deadline: Deadline) -> Connection:
    """Returns the connection with this socket."""
    connection = Connection.__new__(Connection)
    connection.socket = connected
    connection.deadline = deadline
    return connection


def refuse_early(connection: socket.socket) -> None:
    """Refuses a request after its first bytes, like Kiln if the request is too large.

    The client is still sending LARGE_SPEC when the connection ends.
    """
    connection.recv(1024)
    head = f"HTTP/1.1 413 X\r\nContent-Length: {len(TOO_LARGE)}\r\n\r\n"
    connection.sendall(head.encode() + TOO_LARGE)


def vm_document(disks: list[dict[str, Any]] | None = None) -> dict[str, Any]:
    """Returns a VM as Kiln describes it, with an unknown field of a future version."""
    memory = {"size": "128MiB"}
    spec = {"name": "web", "memory": memory, "disks": disks or [], "future": 1}
    return {"name": "web", "state": "running", "process": {"id": 7}, "spec": spec}


def overlay_header(version: int = 2) -> bytes:
    """Returns the header of an empty overlay for a disk of one page, in a version of the format."""
    # In version 2, the data begins at 1 MiB, and the base has the size of the disk.
    data, base = (1 << 20, 8) if version == 2 else (0, 0)
    fields = struct.pack("<8sIIQ16s16sQQ", b"KILN-OVL", version, 0, 8, b"\7" * 16, b"", data, base)
    return fields.ljust(4096, b"\0")


@dataclass
class Request:
    """A request that a fake Kiln process received."""

    line: str
    headers: dict[str, str]
    body: Any
    files: list[int] = field(default_factory=list)

    def write(self, position: int, content: bytes) -> None:
        os.write(self.files[position], content)


Answer = tuple[int, Any] | bytes


def event(number: int, kind: str, **more: object) -> bytes:
    """Returns an event in the stream of a VM."""
    document = {"id": number, "time": "2026-12-23T01:02:03Z", "type": kind, **more}
    return b"data:" + json.dumps(document).encode() + b"\n\n"


class FakeTest(unittest.TestCase):
    """A test with a directory whose path is short enough for sockets."""

    def setUp(self) -> None:
        self.directory = Path(tempfile.mkdtemp(prefix="kiln"))
        self.addCleanup(shutil.rmtree, self.directory)
        self.requests: list[Request] = []

    def names(self, directory: Path | None = None) -> list[str]:
        return sorted(os.listdir(directory or self.directory))

    def serve(self, handle: Callable[[socket.socket], None]) -> str:
        """Calls this with each connection to a new socket, in sequence."""
        directory = Path(tempfile.mkdtemp(prefix="kiln"))
        self.addCleanup(shutil.rmtree, directory)
        path = str(directory / "socket")
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(path)
        self.serve_at(listener, handle)
        return path

    def serve_remotely(self, handle: Callable[[socket.socket], None], tls: ssl.SSLContext) -> str:
        """Does the same with TLS connections, and returns the address."""

        def handle_encrypted(connection: socket.socket) -> None:
            # The kernel would otherwise delay a response until the client has acknowledged the
            # TLS tickets, and discard it if the server closes the connection before that.
            connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            try:
                encrypted = tls.wrap_socket(connection, server_side=True)
            except OSError:
                # The client has the wrong certificate, or refuses the one of the host.
                return
            with encrypted:
                handle(encrypted)
                # The client may have left.
                with contextlib.suppress(OSError):
                    encrypted.unwrap()

        listener = socket.create_server(("127.0.0.1", 0))
        self.serve_at(listener, handle_encrypted)
        return "{}:{}".format(*listener.getsockname())

    def serve_at(self, listener: socket.socket, handle: Callable[[socket.socket], None]) -> None:
        """Calls this with each connection to a listener until the end of the test."""
        listener.listen()
        failures: list[Exception] = []

        def accept() -> None:
            while True:
                connection, _ = listener.accept()
                connection.settimeout(10)
                with connection:
                    if connection.recv(1, socket.MSG_PEEK) == b"\0":
                        return
                    try:
                        handle(connection)
                    except Exception as error:
                        failures.append(error)

        thread = threading.Thread(target=accept)
        thread.start()

        def stop() -> None:
            with socket.socket(listener.family, socket.SOCK_STREAM) as last:
                last.connect(listener.getsockname())
                last.send(b"\0")
            thread.join()
            listener.close()
            self.assertEqual(failures, [])

        self.addCleanup(stop)

    def kiln(self, respond: Callable[[Request], Answer]) -> Client:
        """Returns a client of a fake process that answers with a status and a document, or with
        bytes."""
        return Client(self.serve(self.kiln_answering(respond)), timeout=10)

    def kiln_answering(
        self, respond: Callable[[Request], Answer]
    ) -> Callable[[socket.socket], None]:
        """Returns the connection handler of such a process."""

        def handle(connection: socket.socket) -> None:
            request = _read_request(connection)
            self.requests.append(request)
            answer = respond(request)
            for file in request.files:
                os.close(file)
            if isinstance(answer, tuple):
                status, document = answer
                body = document if isinstance(document, bytes) else json.dumps(document).encode()
                head = f"HTTP/1.1 {status} X\r\nContent-Length: {len(body)}\r\n\r\n"
                answer = head.encode() + body
            # The client may have left if there is no answer.
            if answer:
                connection.sendall(answer)

        return handle

    def agent(self, converse: Callable[["FakeGuest"], None]) -> Agent:
        """Returns an agent whose end of each connection this function handles."""

        def handle(connection: socket.socket) -> None:
            line = connection.recv(13)
            if not line:
                # The time limit of the client may end between its connection and its first line.
                return
            self.assertEqual(line, b"connect 1023\n")
            # The time limit may also end before the answer.
            is_connected = False
            with client_may_leave():
                connection.sendall(b"connected\n")
                is_connected = True
            if is_connected:
                converse(FakeGuest(self, connection))

        return Agent(self.serve(handle))


@contextlib.contextmanager
def client_may_leave() -> Iterator[None]:
    """Ends the block without an error if the client has closed the connection before a write."""
    try:
        yield
    except OSError as error:
        # macOS returns the second one if the client closes the connection at the same time.
        if error.errno not in (errno.EPIPE, errno.ENOTCONN):
            raise


class FakeGuest:
    """The agent's end of a connection."""

    def __init__(self, test: unittest.TestCase, connection: socket.socket) -> None:
        self._test = test
        self._connection = connection_of(connection, Deadline(10))

    def expect(self, kind: Kind, content: bytes | dict[str, Any]) -> None:
        """Receives the next message, and compares it."""
        got_kind, got = receive(self._connection)
        wanted = json.loads(got) if isinstance(content, dict) else got
        self._test.assertEqual((got_kind, wanted), (kind, content))

    def receive(self) -> bytes:
        """Receives the content of the next message."""
        return receive(self._connection)[1]

    def receive_input(self) -> int | None:
        """Receives data until its end. Returns its size, or None if it is incomplete."""
        size = 0
        try:
            while content := self.receive():
                size += len(content)
        except AgentError:
            return None
        return size

    def say(self, kind: Kind, content: bytes | dict[str, Any]) -> None:
        if isinstance(content, dict):
            content = json.dumps(content).encode()
        send(self._connection, kind, content)

    def say_raw(self, content: bytes) -> None:
        self._connection.send(content)

    def wait_for_end(self) -> None:
        # Linux reports a reset if the client has left without reading everything.
        with contextlib.suppress(ConnectionResetError):
            while self._connection.receive(1024):
                pass


def _read_request(connection: socket.socket) -> Request:
    files: list[int] = []
    if isinstance(connection, ssl.SSLSocket):
        content = connection.recv(65536)
    else:
        content, files, _, _ = socket.recv_fds(connection, 65536, 253)
    while b"\r\n\r\n" not in content:
        content += connection.recv(65536)
    head, body = content.split(b"\r\n\r\n", 1)
    line, *fields = head.decode().split("\r\n")
    headers = dict(field.split(": ", 1) for field in fields)
    while len(body) < int(headers["Content-Length"]):
        body += connection.recv(65536)
    document = json.loads(body) if body else None
    return Request(line.removesuffix(" HTTP/1.1"), headers, document, files)
