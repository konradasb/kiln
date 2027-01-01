import contextlib
import errno
import json
import os
import queue
import socket
import ssl
import struct
import threading
import time
import zlib
from collections.abc import Callable
from io import BytesIO
from typing import Any
from unittest import mock

from encrypted import EncryptedTest
from fakes import LARGE_SPEC, NOT_FOUND, Answer, Request, event, refuse_early, vm_document

import kiln
from kiln import _dumps
from kiln._remote import RemoteHost, relay_connection
from kiln._snapshot_stream import store

STATE = {
    "kiln_snapshot": 2,
    "id": "s2",
    "parent": "s1",
    "kiln": "1.0.0",
    "architecture": "x86_64",
    "created": "2026-12-23T01:02:03Z",
    "memory_bytes": 12288,
    "page_bytes": 4096,
    "disks": [{"id": "a", "contents": "full"}],
}


def file(name: str, size: int) -> bytes:
    return json.dumps({"file": {"name": name, "bytes": size}}).encode() + b"\n"


def data(position: int, content: bytes) -> bytes:
    record = {"data": {"position": position, "bytes": len(content)}}
    return json.dumps(record).encode() + b"\n" + content


def stream(*records: bytes) -> bytes:
    content = b"".join([b'{"kiln_snapshot_stream":1}\n', *records])
    return content + json.dumps({"end": {"crc32": f"{zlib.crc32(content):08x}"}}).encode() + b"\n"


def state(**changes: Any) -> bytes:
    content = json.dumps({**STATE, **changes}).encode() + b"\n{}\n"
    return file("state", len(content)) + data(0, content)


PAGES = file("changed-pages", 1)
MEMORY = file("memory", 12288)
VALID = stream(
    *(state(), PAGES, data(0, b"\2"), MEMORY, data(4096, b"m" * 4096)),
    *(file("disk-a", 5), data(0, b"di"), data(3, b"k")),
)
LONG_HEADER = stream(state(padding="x" * 4096), PAGES, MEMORY, file("disk-a", 5))


class RemoteTest(EncryptedTest):
    def remote_kiln(self, respond: Callable[[Request], Answer]) -> kiln.Client:
        address = self.host(self.kiln_answering(respond))
        return kiln.Client.remote(address, self.credentials(), timeout=10)

    def remote_snapshot(self, content: bytes) -> kiln.Client:
        """Returns a client of a VM whose snapshot is this stream."""
        disks = [{"id": "a", "path": "/a", "temporary_overlay": "/tmp"}]

        def respond(request: Request) -> Answer:
            if request.line.startswith("GET"):
                return 200, vm_document(disks)
            self.assertEqual(request.body, {"stream": {"parent": "s1", "disks": ["a"]}})
            return b"HTTP/1.1 200 X\r\nConnection: close\r\n\r\n" + content

        return self.remote_kiln(respond)

    def test_a_remote_vm_answers(self) -> None:
        client = self.remote_kiln(
            lambda request: (
                (200, vm_document()) if request.line.endswith("pause") else (404, NOT_FOUND)
            )
        )
        self.assertEqual(client.pause("web").name, "web")
        with self.assertRaises(kiln.ProblemError) as caught:
            client.vm("other")
        self.assertEqual(caught.exception.code, kiln.ErrorCode.VM_NOT_FOUND)
        self.assertIsNone(client.socket)

    def test_a_refusal_arrives_although_the_request_was_not_read(self) -> None:
        address = self.host(refuse_early)
        client = kiln.Client.remote(address, self.credentials(), timeout=10)
        with self.assertRaises(kiln.ProblemError) as raised:
            client.create(LARGE_SPEC)
        self.assertEqual(raised.exception.code, kiln.ErrorCode.REQUEST_TOO_LARGE)

    def test_events_end_with_the_vm(self) -> None:
        head = b"HTTP/1.1 200 X\r\nConnection: close\r\n\r\n"
        # Then the server closes each connection without a response, like a gateway for a VM without
        # a process.
        answers: list[Answer] = [head + event(1, "started"), head + event(2, "paused")]
        client = self.remote_kiln(lambda _: answers.pop(0) if answers else b"")
        self.assertEqual([received.id for received in client.events("web")], [1, 2])
        self.assertEqual(len(self.requests), 7)

    def test_a_console_carries_both_directions(self) -> None:
        head = b"HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln-console\r\n\r\n"
        # The content exceeds the buffers of all sockets.
        content = os.urandom(4 << 20)
        ended = threading.Event()

        def handle(connection: socket.socket) -> None:
            request = b""
            while not request.endswith(b"\r\n\r\n"):
                request += connection.recv(1)
            # The first output is in the same TLS record as the headers.
            connection.sendall(head + b"login: ")
            received = bytearray()
            while len(received) < len(content):
                received += connection.recv(65536)
            connection.sendall(received)
            with contextlib.suppress(OSError):
                self.assertEqual(connection.recv(1), b"")
            ended.set()

        client = kiln.Client.remote(self.host(handle), self.credentials(), timeout=10)
        with client.console("web") as console:
            console.settimeout(10)
            self.assertEqual(console.recv(7, socket.MSG_WAITALL), b"login: ")
            console.sendall(content)
            output = bytearray()
            while len(output) < len(content):
                output += console.recv(65536)
            self.assertTrue(output == content)
            self.assertFalse(ended.is_set())
        self.assertTrue(ended.wait(10))

    def test_a_migration_reaches_another_host(self) -> None:
        def receive(connection: socket.socket) -> None:
            request = b""
            while not request.endswith(b"\r\n\r\n{}"):
                request += connection.recv(1)
            connection.sendall(b"HTTP/1.1 101 X\r\nUpgrade: kiln-migration\r\n\r\n")
            self.assertEqual(connection.recv(5), b"state")
            connection.sendall(b"done")

        def respond(request: Request) -> Answer:
            if request.files:
                with socket.socket(fileno=os.dup(request.files[0])) as connection:
                    connection.sendall(b"state")
                    self.assertEqual(connection.recv(4, socket.MSG_WAITALL), b"done")
            return 200, vm_document()

        destination = kiln.Client.remote(self.host(receive), self.credentials(), timeout=10)
        source = self.kiln(respond)
        self.assertEqual(source.migrate("web", destination).name, "web")
        with self.assertRaises(kiln.NotPossibleRemotelyError):
            destination.migrate("web", source)

    def test_programs_in_a_remote_guest_are_reachable(self) -> None:
        head = b"HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln-vsock\r\n\r\n"
        answers = [b"refused port-closed\n", b"connected\n"]

        def handle(connection: socket.socket) -> None:
            request = b""
            while not request.endswith(b"\r\n\r\n"):
                request += connection.recv(1)
            self.assertTrue(request.startswith(b"GET /v1/vms/web/vsock HTTP/1.1\r\n"), request)
            connection.sendall(head)
            self.assertEqual(connection.recv(100), b"connect 80\n")
            connection.sendall(answers.pop(0))
            if not answers:
                connection.sendall(connection.recv(100))

        client = kiln.Client.remote(self.host(handle), self.credentials())
        with client.connect_to_guest("web", 80, timeout=10) as program:
            program.sendall(b"hello")
            self.assertEqual(program.recv(100), b"hello")

    def test_both_ends_need_the_right_authority(self) -> None:
        address = self.host(self.kiln_answering(lambda _: (200, {"vms": []})))
        self.assertEqual(kiln.Client.remote(address, self.credentials()).vms(), [])
        with self.assertRaisesRegex(kiln.NotConnectedError, "certificate"):
            kiln.Client.remote(address, self.credentials(trusted="other")).vms()
        with self.assertRaises(kiln.ConnectionLostError):
            kiln.Client.remote(address, self.credentials("stranger")).vms()

    def test_a_remote_client_needs_an_address_and_credentials(self) -> None:
        for address in ["", "host", "host:", ":1", "host:65536", "host:x", "::1:7443"]:
            with self.assertRaises(ValueError, msg=address):
                kiln.Client.remote(address, self.credentials())
        kiln.Client.remote("[::1]:7443", self.credentials())
        for name, trusted in [("nothing", "ours"), ("client", "nothing")]:
            with self.assertRaisesRegex(kiln.KilnError, "nothing.pem"):
                kiln.Client.remote("host:1", self.credentials(name, trusted))

    def test_a_silent_host_does_not_exceed_the_time_limit(self) -> None:
        with socket.create_server(("127.0.0.1", 0)) as listener:
            address = "{}:{}".format(*listener.getsockname())
            client = kiln.Client.remote(address, self.credentials(), timeout=0.03)
            with self.assertRaises(TimeoutError):
                client.vms()
        # The short time limit could expire before the refusal on a busy host.
        with self.assertRaises(kiln.NotConnectedError):
            kiln.Client.remote(address, self.credentials()).vms()

    def test_open_files_are_not_sent_to_another_host(self) -> None:
        client = kiln.Client.remote("127.0.0.1:1", self.credentials())
        spec = kiln.VmSpec(boot=kiln.BootSpec(kernel="/dev/fd/0"))
        requests: list[Callable[[], object]] = [
            lambda: client.create(spec),
            lambda: client.fork("web", []),
            lambda: client.record_working_set("web", "/nothing"),
        ]
        for request in requests:
            with self.assertRaises(kiln.NotPossibleRemotelyError):
                request()

    def test_a_dump_is_stored_on_this_host(self) -> None:
        notes = b"OSRELEASE=6.18.53\n"
        header = struct.pack(
            "<16sHHIQQQIHHHHHH", b"\x7fELF", 4, 62, 1, 0, 64, 0, 0, 64, 56, 2, 0, 0, 0
        )
        table = struct.pack("<IIQQQQQQ", 4, 0, 176, 0, 0, len(notes), 0, 0)
        table += struct.pack("<IIQQQQQQ", 1, 7, 4096, 0, 0, 4096, 8192, 0)
        content = (header + table + notes).ljust(8192, b"\0")
        path = self.directory / "web.core"
        for received in (content, content[:-1], content[:100], b""):

            def respond(request: Request, received: bytes = received) -> Answer:
                self.assertEqual(request.body, {"stream": {}})
                return b"HTTP/1.1 200 X\r\nConnection: close\r\n\r\n" + received

            client = self.remote_kiln(respond)
            if received == content:
                self.assertEqual(client.create_dump("web", path).kernel, "6.18.53")
                self.assertEqual(path.read_bytes(), content)
                path.unlink()
            else:
                with self.assertRaises(kiln.InvalidResponseError):
                    client.create_dump("web", path)
                self.assertFalse(path.exists())

    def test_the_notes_of_a_dump_are_read_once(self) -> None:
        count, size = 1000, 1 << 20
        header = struct.pack(
            "<16sHHIQQQIHHHHHH", b"\x7fELF", 4, 62, 1, 0, 64, 0, 0, 64, 56, count, 0, 0, 0
        )
        table = struct.pack("<IIQQQQQQ", 4, 0, 0, 0, 0, size, 0, 0) * count
        path = self.directory / "web.core"
        path.write_bytes((header + table).ljust(size, b"\0"))
        with path.open("rb") as file, mock.patch.object(os, "pread", wraps=os.pread) as pread:
            _dumps._read(file.fileno(), size)
        self.assertLess(sum(call.args[1] for call in pread.call_args_list), 20 * size)

    def test_a_lost_host_is_a_lost_connection(self) -> None:
        # The kernel reports this after its keepalive probes, also without a time limit.
        lost = TimeoutError(errno.ETIMEDOUT, "Operation timed out")
        receive = ssl.SSLSocket.recv

        def receive_or_fail(connection: ssl.SSLSocket, *arguments: int) -> bytes:
            # The fake host uses the same class.
            if connection.server_side:
                return receive(connection, *arguments)
            raise lost

        client = self.remote_kiln(lambda _: b"")
        with (
            mock.patch.object(ssl.SSLSocket, "recv", receive_or_fail),
            self.assertRaises(kiln.ConnectionLostError),
        ):
            client.vm("web")

    def test_a_host_receives_the_input_of_a_user_that_has_left(self) -> None:
        head = b"HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln-console\r\n\r\n"
        left = threading.Event()
        sizes: queue.SimpleQueue[int] = queue.SimpleQueue()

        def handle(connection: socket.socket) -> None:
            request = b""
            while not request.endswith(b"\r\n\r\n"):
                request += connection.recv(1)
            connection.sendall(head + b"unread output")
            left.wait(10)
            size = 0
            with contextlib.suppress(OSError):
                while received := connection.recv(65536):
                    size += len(received)
                    connection.sendall(b"more output")
            sizes.put(size)

        client = kiln.Client.remote(self.host(handle), self.credentials(), timeout=10)
        sent = 0
        with client.console("web") as console:
            # All buffers are full if nothing was accepted for a while.
            console.settimeout(0.1)
            with contextlib.suppress(TimeoutError):
                while True:
                    sent += console.send(bytes(65536))
        # The relay notices the end before the host reads.
        time.sleep(0.05)
        left.set()
        self.assertEqual(sizes.get(timeout=20), sent)

    def test_the_time_limit_includes_the_name_lookup(self) -> None:
        client = kiln.Client.remote("https://host.example", self.credentials(), timeout=0.05)
        is_over = threading.Event()
        self.addCleanup(is_over.set)

        def resolve(*_: Any, **__: Any) -> list[Any]:
            is_over.wait(10)
            return []

        with (
            mock.patch.object(socket, "getaddrinfo", side_effect=resolve),
            self.assertRaises(TimeoutError),
        ):
            client.vm("web")

    def test_a_connection_without_a_relay_is_closed(self) -> None:
        encrypted = mock.create_autospec(ssl.SSLSocket, instance=True)
        failure = RuntimeError("can't start new thread")
        with (
            mock.patch.object(threading.Thread, "start", side_effect=failure),
            self.assertRaises(RuntimeError),
        ):
            relay_connection(encrypted)
        encrypted.close.assert_called_once_with()

    def test_a_host_that_does_not_answer_is_not_connected(self) -> None:
        # The kernel has a time limit for a connection, also if the request has none.
        client = self.remote_kiln(lambda _: b"")
        lost = TimeoutError(errno.ETIMEDOUT, "Operation timed out")
        with (
            mock.patch.object(socket.socket, "connect", side_effect=lost),
            self.assertRaises(kiln.NotConnectedError),
        ):
            client.vm("web")

    def test_an_address_of_an_unsupported_family_is_skipped(self) -> None:
        client = self.remote_kiln(lambda _: (200, vm_document()))
        host = client._target
        assert isinstance(host, RemoteHost)
        addresses = socket.getaddrinfo("127.0.0.1", host._address.port, type=socket.SOCK_STREAM)
        unsupported = (255, socket.SOCK_STREAM, 0, "", ("::1", 1))
        with mock.patch.object(socket, "getaddrinfo", return_value=[unsupported, *addresses]):
            self.assertEqual(client.vm("web").name, "web")

    def test_an_address_without_an_answer_leaves_time_for_the_next_one(self) -> None:
        client = self.remote_kiln(lambda _: (200, vm_document()))
        host = client._target
        assert isinstance(host, RemoteHost)
        addresses = socket.getaddrinfo("127.0.0.1", host._address.port, type=socket.SOCK_STREAM)
        silent = (*addresses[0][:4], ("127.0.0.1", 1))
        connect = socket.socket.connect

        def connect_unless_silent(connection: socket.socket, address: Any) -> None:
            if address != silent[4]:
                return connect(connection, address)
            time.sleep(connection.gettimeout() or 0)
            raise TimeoutError("timed out")

        with (
            mock.patch.object(socket, "getaddrinfo", return_value=[silent, *addresses]),
            mock.patch.object(socket.socket, "connect", connect_unless_silent),
        ):
            client.timeout = 2
            self.assertEqual(client.vm("web").name, "web")

    def test_an_incomplete_chunk_is_a_lost_connection(self) -> None:
        head = b"HTTP/1.1 200 X\r\nTransfer-Encoding: chunked\r\n\r\n"
        client = self.remote_kiln(lambda _: head + b"100\r\n: hello\n")
        path = self.directory / "web.core"
        with self.assertRaises(kiln.ConnectionLostError):
            client.create_dump("web", path)
        self.assertFalse(path.exists())

    def test_a_snapshot_is_stored_on_this_host(self) -> None:
        directory = self.directory / "snapshot"
        snapshot = self.remote_snapshot(VALID).snapshot("web", directory, changes_since="s1")
        self.assertEqual(
            (snapshot.id, snapshot.parent, snapshot.memory_size, snapshot.disks),
            ("s2", "s1", "12KiB", ["a"]),
        )
        self.assertEqual(self.names(directory), ["changed-pages", "disk-a", "memory", "state"])
        gap = b"\0" * 4096
        self.assertEqual((directory / "memory").read_bytes(), gap + b"m" * 4096 + gap)
        self.assertEqual((directory / "disk-a").read_bytes(), b"di\0k\0")
        self.assertEqual(json.loads((directory / "state").read_bytes().split(b"\n")[0]), STATE)

    def test_a_stream_is_copied(self) -> None:
        client = self.remote_snapshot(VALID)
        with (self.directory / "stream").open("wb") as output:
            snapshot = client.stream_snapshot("web", output, changes_since="s1")
        self.assertEqual(snapshot.id, "s2")
        self.assertEqual((self.directory / "stream").read_bytes(), VALID)
        with (self.directory / "stream").open("rb") as output, self.assertRaises(OSError) as caught:
            client.stream_snapshot("web", output, changes_since="s1")
        self.assertNotIsInstance(caught.exception, kiln.KilnError)

    def test_a_stalled_reader_does_not_exceed_the_time_limit(self) -> None:
        content = stream(state(), file("changed-pages", 1 << 20), data(0, b"c" * (1 << 20)))
        client = self.remote_snapshot(content)
        client.timeout = 0.2
        reader, writer = os.pipe()
        try:
            with self.assertRaises(TimeoutError):
                client.stream_snapshot("web", writer, changes_since="s1")
        finally:
            os.close(reader)
            os.close(writer)

    def test_a_damaged_stream_leaves_no_files(self) -> None:
        invalid, lost = kiln.InvalidResponseError, kiln.ConnectionLostError
        cases: dict[str, tuple[bytes, type[Exception]]] = {
            "nothing": (b"", lost),
            "no stream": (b"hello\n", invalid),
            "newer format": (b'{"kiln_snapshot_stream":2}\n', invalid),
            "endless line": (b"x" * 100_000, invalid),
            "cut in a line": (VALID[:-3], lost),
            "cut in data": (VALID[:-60], lost),
            "changed byte": (VALID.replace(b"mmm", b"mnm", 1), invalid),
            "unknown record": (stream(state(), b'{"other":1}\n'), invalid),
            "no object": (stream(b"[]\n"), invalid),
            "no state": (stream(MEMORY), invalid),
            "gap in the state": (stream(file("state", 9), data(1, b"x")), invalid),
            "missing file": (stream(state(), PAGES, MEMORY), invalid),
            "wrong order": (stream(state(), MEMORY), invalid),
            "wrong size": (stream(state(), PAGES, file("memory", 1)), invalid),
            "negative size": (stream(state(), file("changed-pages", -1)), invalid),
            "huge size": (stream(state(), file("changed-pages", 1 << 63)), invalid),
            "data past the end": (stream(state(), PAGES, data(0, b"xx")), invalid),
            "data twice": (stream(state(), PAGES, data(0, b"x"), data(0, b"x")), invalid),
            "disk twice": (stream(state(disks=[{"id": "a"}, {"id": "a"}])), invalid),
            "path as a disk": (stream(state(disks=[{"id": "/../a"}])), invalid),
            "number as a disk": (stream(state(disks=[{"id": 1}])), invalid),
            "no ID": (stream(state(id=None)), invalid),
            "long header": (LONG_HEADER, invalid),
        }
        for name, (content, error) in cases.items():
            with self.subTest(name), self.assertRaises(error):
                store(BytesIO(content), self.directory / "snapshot")
            self.assertEqual(self.names(), [], name)
        client = self.remote_snapshot(VALID[:-60])
        with self.assertRaises(lost):
            client.snapshot("web", self.directory / "snapshot", changes_since="s1")
        self.assertEqual(self.names(), [])
