import contextlib
import errno
import http.client
import io
import os
import queue
import signal
import socket
import struct
import subprocess
import tempfile
import threading
from collections.abc import Callable
from pathlib import Path
from typing import Any
from unittest import mock

from fakes import FakeGuest, FakeTest, client_may_leave, connection_of

import kiln
from kiln._connection import Connection, Deadline
from kiln._copies import copy_out
from kiln._messages import MAX_CONTENT_SIZE, Kind, message_of
from kiln.guest import open_port
from kiln.guest_connection import GuestConnection, connect_to_server


def time_for_one_attempt() -> contextlib.AbstractContextManager[Any]:
    """Ends the time limit of a client when it waits for its second attempt to connect.

    A short limit could end before the first attempt has failed.
    """
    return mock.patch.object(Deadline, "sleep", side_effect=TimeoutError)


class GuestTest(FakeTest):
    def test_a_reset_by_the_process_of_the_vm_is_a_lost_connection(self) -> None:
        with socket.create_server(("127.0.0.1", 0)) as listener:
            near = socket.create_connection(listener.getsockname())
            far, _ = listener.accept()
        with GuestConnection(connection_of(near, Deadline(None))) as connection:
            # Closing the socket then sends a reset.
            far.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            far.close()
            with self.assertRaises(kiln.ConnectionLostError):
                connection.recv(1)

    def answering(self, *answers: bytes) -> str:
        waiting = list(answers)

        def handle(connection: socket.socket) -> None:
            request = connection.recv(100)
            if not request:
                return  # The client gave up before it asked, as its time was over.
            self.assertEqual(request, b"connect 80\n")
            # The client may stop before it has received the response.
            with client_may_leave():
                connection.sendall(waiting.pop(0) if len(waiting) > 1 else waiting[0])

        return self.serve(handle)

    def test_a_connection_waits_for_a_listener(self) -> None:
        closed = b"refused port-closed\n"
        path = self.answering(closed, closed, b"connected\nhello")
        with kiln.connect_to_guest(path, 80) as connection:
            self.assertEqual(connection.recv(100), b"hello")

    def test_a_failed_connection_reports_the_reason(self) -> None:
        with time_for_one_attempt(), self.assertRaises(kiln.PortClosedError):
            kiln.connect_to_guest(self.answering(b"refused port-closed\n"), 80)
        with self.assertRaisesRegex(kiln.KilnError, "refused: reset"):
            kiln.connect_to_guest(self.answering(b"refused reset\n"), 80)
        with self.assertRaises(kiln.ConnectionLostError):
            kiln.connect_to_guest(self.answering(b"conn"), 80)

    def test_a_refusal_can_precede_the_request(self) -> None:
        def refused(deadline: Deadline) -> Connection:
            client, server = socket.socketpair()
            with server:
                server.sendall(b"refused too-many-connections\n")
            return connection_of(client, deadline)

        with self.assertRaisesRegex(kiln.KilnError, "refused: too-many-connections"):
            open_port(refused, 80, Deadline(10))


class GuestConnectionTest(FakeTest):
    def connect(self, converse: Callable[[FakeGuest], None]) -> kiln.GuestConnection:
        """Connects to a server that a function simulates."""

        def accept(guest: FakeGuest) -> None:
            guest.expect(Kind.REQUEST, {"connect": {"port": 80}})
            guest.say(Kind.CONNECTED, {})
            converse(guest)

        connection = self.agent(accept).connect(80)
        self.addCleanup(connection.close)
        return connection

    def refusing(self, *reasons: str) -> kiln.Agent:
        """Returns an agent that refuses the first connections for these reasons."""
        waiting = list(reasons)

        def converse(guest: FakeGuest) -> None:
            # The patience of the client may end before its request, or before the answer.
            with contextlib.suppress(kiln.AgentError), client_may_leave():
                guest.expect(Kind.REQUEST, {"connect": {"port": 80}})
                if waiting:
                    guest.say(Kind.REFUSED, {"reason": waiting.pop(0), "message": "no"})
                else:
                    guest.say(Kind.CONNECTED, {})

        return self.agent(converse)

    def test_a_server_can_respond_after_the_end_of_the_request(self) -> None:
        received: list[int | None] = []

        def converse(guest: FakeGuest) -> None:
            received.append(guest.receive_input())
            guest.say(Kind.OUTPUT, b"hello ")
            guest.say(Kind.OUTPUT, b"world")
            guest.say(Kind.OUTPUT, b"")

        connection = self.connect(converse)
        connection.sendall(b"")
        connection.sendall(bytes(1_000_000))
        connection.shutdown(socket.SHUT_WR)
        with self.assertRaises(BrokenPipeError):
            connection.sendall(b"more")
        self.assertEqual(connection.recv(3), b"hel")
        with connection.makefile("rb") as file:
            connection.close()
            self.assertEqual(file.read(), b"lo world")
        self.assertEqual(received, [1_000_000])

    def test_a_close_ends_the_data(self) -> None:
        received: queue.Queue[int | None] = queue.Queue()
        is_full = threading.Event()

        def converse(guest: FakeGuest) -> None:
            is_full.wait(10)
            received.put(guest.receive_input())

        connection = self.connect(converse)
        connection.settimeout(0.02)
        sent = 0
        with contextlib.suppress(TimeoutError):
            while True:
                sent += connection.send(bytes(1000))
        is_full.set()
        connection.close()
        self.assertEqual(received.get(timeout=10), sent)

    def test_a_lost_connection_is_not_the_end_of_the_data(self) -> None:
        def read_until(end: Callable[[FakeGuest], None], error: type[Exception]) -> None:
            def converse(guest: FakeGuest) -> None:
                guest.say(Kind.OUTPUT, b"half")
                end(guest)

            connection = self.connect(converse)
            self.assertEqual(connection.recv(100), b"half")
            with self.assertRaises(error):
                connection.recv(100)

        def reset(guest: FakeGuest) -> None:
            guest.say(Kind.REFUSED, {"reason": "connection-reset", "message": "reset"})

        read_until(lambda _: None, kiln.ConnectionLostError)
        read_until(lambda guest: guest.say_raw(b"\x05\x04"), ConnectionError)
        read_until(reset, kiln.GuestConnectionResetError)
        read_until(reset, ConnectionResetError)
        read_until(lambda guest: guest.say(Kind.ENDED, {"exited": 0}), kiln.AgentError)
        read_until(lambda guest: guest.say_raw(b"\x05" + b"\xff" * 4), kiln.AgentError)

    def test_a_timeout_loses_no_data(self) -> None:
        is_timed_out = threading.Event()

        def converse(guest: FakeGuest) -> None:
            for part in [b"\x05\x04\0", b"\0\0te"]:
                guest.say_raw(part)
                is_timed_out.clear()
                is_timed_out.wait(10)
            guest.say_raw(b"xt")

        connection = self.connect(converse)
        connection.settimeout(0.001)
        timeouts = 0
        while True:
            try:
                content = connection.recv(100)
                break
            except TimeoutError:
                timeouts += 1
                is_timed_out.set()
        self.assertEqual(content, b"text")
        self.assertGreater(timeouts, 0)

    def test_a_connection_waits_for_the_server(self) -> None:
        self.refusing("port-closed", "port-closed").connect(80).close()

    def test_a_failed_connection_reports_the_reason(self) -> None:
        with time_for_one_attempt(), self.assertRaises(kiln.PortClosedError):
            self.refusing("port-closed").connect(80)
        with self.assertRaisesRegex(kiln.AgentTooOldError, "a newer kiln-agent"):
            self.refusing("invalid-request").connect(80)
        silent = self.agent(lambda guest: guest.wait_for_end())
        silent.patience = 0.05
        with self.assertRaises(TimeoutError):
            silent.connect(80)

    def test_a_refusal_of_the_agent_can_precede_the_request(self) -> None:
        def closed(answer: bytes) -> Connection:
            client, server = socket.socketpair()
            with server:
                server.sendall(answer)
            return connection_of(client, Deadline(10))

        refused = message_of(Kind.REFUSED, b'{"reason":"failed","message":"too many connections"}')
        target = str(self.directory / "copy")
        for request in (
            lambda connection: connect_to_server(connection, 80),
            lambda connection: copy_out(connection, "/etc/hosts", target, None),
        ):
            for answer, problem in ((refused, "too many connections"), (b"", "ended early")):
                with (
                    closed(answer) as connection,
                    self.assertRaisesRegex(kiln.AgentError, problem),
                ):
                    request(connection)

    def test_an_http_client_can_use_a_connection(self) -> None:
        def converse(guest: FakeGuest) -> None:
            request = guest.receive()
            self.assertTrue(request.startswith(b"GET /page HTTP/1.1\r\n"), request)
            guest.say(Kind.OUTPUT, b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello")
            guest.say(Kind.OUTPUT, b"")

        client = http.client.HTTPConnection("guest")
        client.sock = self.connect(converse)
        client.request("GET", "/page")
        with client.getresponse() as response:
            self.assertEqual(response.read(), b"hello")


class CommandTest(FakeTest):
    def test_a_command_has_its_input_and_output(self) -> None:
        def converse(guest: FakeGuest) -> None:
            run = {
                "program": "sort",
                "arguments": ["-r"],
                "environment": {"A": "b"},
                "directory": "/srv",
                "user": "web",
            }
            guest.expect(Kind.REQUEST, {"run": run})
            guest.expect(Kind.INPUT, b"input")
            guest.expect(Kind.INPUT, b"")
            guest.say(Kind.ERROR_OUTPUT, b"careful")
            guest.say(Kind.OUTPUT, b"one ")
            guest.say(Kind.OUTPUT, b"two")
            guest.say(Kind.ENDED, {"exited": 3})

        agent = self.agent(converse)
        options: dict[str, Any] = {"env": {"A": "b"}, "cwd": "/srv", "user": "web"}
        done = agent.run(["sort", "-r"], input="input", text=True, **options)
        self.assertEqual((done.returncode, done.stdout, done.stderr), (3, "one two", "careful"))
        with self.assertRaises(subprocess.CalledProcessError) as raised:
            agent.run(["sort", "-r"], input=b"input", check=True, **options)
        self.assertEqual(raised.exception.output, b"one two")

    def test_a_command_can_be_signalled_and_resized(self) -> None:
        is_ready = threading.Event()

        def converse(guest: FakeGuest) -> None:
            terminal = {"rows": 24, "columns": 80}
            guest.expect(Kind.REQUEST, {"run": {"program": "top", "terminal": terminal}})
            guest.expect(Kind.INPUT, b"")
            is_ready.set()
            guest.expect(Kind.CONTROL, {"resize": {"rows": 50, "columns": 132}})
            for number in (10, 18, 28, 15):
                guest.expect(Kind.CONTROL, {"signal": number})
            guest.say(Kind.ENDED, {"signalled": 15})

        with self.agent(converse).start(["top"], terminal=kiln.TerminalSize(24, 80)) as command:
            self.assertTrue(is_ready.wait(10))
            self.assertIsNone(command.returncode)
            command.resize(kiln.TerminalSize(50, 132))
            # The first two have other numbers on macOS.
            for number in (signal.SIGUSR1, signal.SIGCONT, 28):
                command.send_signal(number)
            # The agent would end the command.
            for invalid in (0, 34, -1):
                with self.assertRaises(ValueError):
                    command.send_signal(invalid)
            command.send_signal(signal.SIGTERM)
            self.assertEqual(command.wait(10), -15)
            command.send_signal(signal.SIGTERM)

    def test_a_command_is_killed_after_its_timeout(self) -> None:
        def converse(guest: FakeGuest) -> None:
            guest.say(Kind.OUTPUT, b"so far")
            guest.wait_for_end()

        with self.assertRaises(subprocess.TimeoutExpired) as raised:
            self.agent(converse).run(["sleep"], timeout=0.2)
        self.assertEqual(raised.exception.output, b"so far")

    def test_the_output_is_limited(self) -> None:
        def converse(guest: FakeGuest) -> None:
            guest.expect(Kind.REQUEST, {"run": {"program": "yes"}})
            guest.say(Kind.OUTPUT, b"123456")
            guest.say(Kind.ERROR_OUTPUT, "12\N{EURO SIGN}".encode())
            # The client closes the connection when the output exceeds the limit.
            with client_may_leave():
                guest.say(Kind.ENDED, {"exited": 0})

        agent = self.agent(converse)
        for enough in [11, None]:
            self.assertEqual(agent.run(["yes"], max_output=enough).stdout, b"123456")
        with self.assertRaises(kiln.OutputTooLargeError) as raised:
            agent.run(["yes"], max_output=10, text=True)
        error = raised.exception
        self.assertEqual((error.stdout, error.stderr), ("123456", "12\N{REPLACEMENT CHARACTER}"))
        # Discarded output does not count.
        with agent.start(["yes"], stdout=io.BytesIO(), max_output=6) as command:
            self.assertEqual(command.wait(10), 0)

    def test_invalid_messages_of_an_agent_are_refused(self) -> None:
        for name, answer in (
            ("nothing", b""),
            ("no JSON", b"\x07\x01\0\0\0{"),
            ("no document", b"\x07\x01\0\0\x005"),
            ("no ending", b"\x07\x02\0\0\0{}"),
            ("another kind", b"\x63\0\0\0\0"),
            ("a huge message", b"\x05\xff\xff\xff\xff"),
        ):

            def converse(guest: FakeGuest, answer: bytes = answer) -> None:
                guest.expect(Kind.REQUEST, {"run": {"program": "id"}})
                guest.expect(Kind.INPUT, b"")
                guest.say_raw(answer)

            with self.subTest(name), self.assertRaises(kiln.AgentError):
                self.agent(converse).run(["id"])

    def test_a_refusal_raises_an_os_error(self) -> None:
        def converse(guest: FakeGuest) -> None:
            guest.say(Kind.REFUSED, {"reason": "not-found", "message": "no such program"})
            guest.wait_for_end()

        agent = self.agent(converse)
        with self.assertRaisesRegex(FileNotFoundError, "refused the request: no such program"):
            agent.run(["nothing"])
        with self.assertRaises(kiln.AgentError):
            agent.copy_out("/nothing", self.directory / "copy")

    def test_a_refusal_cannot_control_a_terminal(self) -> None:
        def converse(guest: FakeGuest) -> None:
            guest.say(Kind.REFUSED, {"reason": "failed", "message": "a\x1b[2J\x9b\nė"})
            guest.wait_for_end()

        with self.assertRaises(kiln.AgentError) as raised:
            self.agent(converse).run(["nothing"])
        self.assertTrue(str(raised.exception).endswith(": a\ufffd[2J\ufffd\ufffdė"))

    def test_a_failure_of_the_input_is_reported(self) -> None:
        class BrokenFile(io.BytesIO):
            def read(self, _size: int | None = -1, /) -> bytes:
                raise OSError("the disk is broken")

        code = 0

        def converse(guest: FakeGuest) -> None:
            guest.expect(Kind.REQUEST, {"run": {"program": "cat"}})
            guest.expect(Kind.INPUT, b"")
            guest.say(Kind.ENDED, {"exited": code})

        agent = self.agent(converse)
        for stdin, error in (
            (BrokenFile(), OSError),
            (io.StringIO("text"), TypeError),
            (io.TextIOWrapper(io.BytesIO(b"\xff"), "utf-8"), UnicodeDecodeError),
        ):
            command = agent.start(["cat"], stdin=stdin)  # type: ignore[arg-type]
            with self.subTest(error), command, self.assertRaises(error):
                command.wait(2)
        # The result of the command takes precedence.
        code = 3
        with agent.start(["cat"], stdin=BrokenFile()) as command:
            self.assertEqual(command.wait(2), 3)
        # A closed file is the end of the input.
        code = 0
        closed = io.BytesIO(b"text")
        closed.close()
        with agent.start(["cat"], stdin=closed) as command:
            self.assertEqual(command.wait(2), 0)

    def test_a_large_part_of_the_input_is_divided(self) -> None:
        class GenerousFile(io.BytesIO):
            def read(self, _size: int | None = -1, /) -> bytes:
                return super().read()

        def converse(guest: FakeGuest) -> None:
            guest.expect(Kind.REQUEST, {"run": {"program": "cat"}})
            guest.expect(Kind.INPUT, b"x" * MAX_CONTENT_SIZE)
            guest.expect(Kind.INPUT, b"x")
            guest.expect(Kind.INPUT, b"")
            guest.say(Kind.ENDED, {"exited": 0})

        content = GenerousFile(b"x" * (MAX_CONTENT_SIZE + 1))
        with self.agent(converse).start(["cat"], stdin=content) as command:
            self.assertEqual(command.wait(2), 0)

    def test_a_command_without_threads_is_killed(self) -> None:
        is_killed = threading.Event()

        def converse(guest: FakeGuest) -> None:
            guest.wait_for_end()
            is_killed.set()

        agent = self.agent(converse)
        with (
            mock.patch("kiln.command.threading.Thread", side_effect=RuntimeError),
            self.assertRaises(RuntimeError) as raised,
        ):
            agent.start(["sleep"])
        # The traceback refers to the connection until here.
        self.assertTrue(is_killed.wait(2))
        del raised

    def test_a_blocked_output_does_not_block_the_end(self) -> None:
        is_blocked, may_continue = threading.Event(), threading.Event()

        class BlockedFile(io.BytesIO):
            def write(self, _content: Any, /) -> int:
                is_blocked.set()
                may_continue.wait(10)
                return 0

        def converse(guest: FakeGuest) -> None:
            guest.say(Kind.OUTPUT, b"text")
            guest.wait_for_end()

        command = self.agent(converse).start(["yes"], stdout=BlockedFile())
        self.assertTrue(is_blocked.wait(2))
        closing = threading.Thread(target=command.close)
        with mock.patch("kiln.command._CLOSE_TIMEOUT", 0.1):
            closing.start()
            closing.join(2)
        is_closed = not closing.is_alive()
        may_continue.set()
        closing.join()
        self.assertTrue(is_closed)

    def test_an_output_can_end_its_command(self) -> None:
        commands: queue.Queue[kiln.Command] = queue.Queue()
        is_closed = threading.Event()

        class SufficientFile(io.BytesIO):
            def write(self, _content: Any, /) -> int:
                commands.get(timeout=2).close()
                is_closed.set()
                return 0

        def converse(guest: FakeGuest) -> None:
            guest.say(Kind.OUTPUT, b"text")
            guest.wait_for_end()

        command = self.agent(converse).start(["yes"], stdout=SufficientFile())
        commands.put(command)
        self.assertTrue(is_closed.wait(2))
        with self.assertRaises(kiln.KilnError):
            command.wait(2)

    def test_unread_input_is_not_an_error(self) -> None:
        def converse(guest: FakeGuest) -> None:
            guest.expect(Kind.REQUEST, {"run": {"program": "true"}})
            guest.say(Kind.ENDED, {"exited": 0})

        command = self.agent(converse).start(["true"], stdin=io.BytesIO(b"x" * 10_000_000))
        self.assertEqual(command.wait(10), 0)


ROOT = b'{"path":[],"kind":"directory","mode":493}'


class CopyTest(FakeTest):
    def sending(self, *messages: bytes) -> kiln.Agent:
        """Returns an agent that sends this tree, and then reports success."""

        def converse(guest: FakeGuest) -> None:
            guest.expect(Kind.REQUEST, {"read_files": {"path": "/srv/site"}})
            try:
                for message in messages:
                    is_entry = message.startswith(b"{")
                    guest.say(Kind.ENTRY if is_entry else Kind.OUTPUT, message)
                guest.say(Kind.ENDED, {"exited": 0})
            except OSError:
                # The client disconnects after an invalid message.
                pass

        return self.agent(converse)

    def test_a_tree_is_copied_in(self) -> None:
        site = self.directory / "site"
        (site / "a").mkdir(parents=True)
        (site / "a").chmod(0o750)
        site.chmod(0o755)
        (site / "a/page").write_text("hello")
        (site / "a/page").chmod(0o640)
        (site / "link").symlink_to("a/page")
        link_mode = (site / "link").lstat().st_mode & 0o777

        def converse(guest: FakeGuest) -> None:
            guest.expect(Kind.REQUEST, {"write_files": {"path": "/srv", "name": "site"}})
            guest.expect(Kind.ENTRY, {"path": [], "kind": "directory", "mode": 0o755})
            guest.expect(Kind.ENTRY, {"path": ["a"], "kind": "directory", "mode": 0o750})
            guest.expect(Kind.ENTRY, {"path": ["a", "page"], "kind": "file", "mode": 0o640})
            guest.expect(Kind.INPUT, b"hello")
            link = {"path": ["link"], "kind": "link", "target": "a/page", "mode": link_mode}
            guest.expect(Kind.ENTRY, link)
            guest.expect(Kind.INPUT, b"")
            guest.say(Kind.ENDED, {"exited": 0})

        self.agent(converse).copy_in(site, "/srv")

    def test_names_that_are_not_unicode_are_not_copied(self) -> None:
        def converse(guest: FakeGuest) -> None:
            guest.receive()
            guest.expect(Kind.ENTRY, {"path": [], "kind": "directory", "mode": 0o755})
            guest.wait_for_end()

        site = self.directory / "site"
        site.mkdir(mode=0o755)
        (site / "link").symlink_to(os.fsdecode(b"\xff"))
        with self.assertRaisesRegex(ValueError, "the target of .* is not valid UTF-8"):
            self.agent(converse).copy_in(site, "/srv")
        (site / "link").unlink()
        # macOS does not permit such a name.
        with (
            mock.patch.object(os, "listdir", return_value=[os.fsdecode(b"\xff")]),
            mock.patch.object(os, "lstat", return_value=site.stat()),
            self.assertRaisesRegex(ValueError, "the name of .* is not valid UTF-8"),
        ):
            self.agent(converse).copy_in(site, "/srv")

    def test_a_copy_reports_the_reason_of_the_end(self) -> None:
        def refuse(guest: FakeGuest) -> None:
            guest.receive()
            guest.say(Kind.REFUSED, {"reason": "not-permitted", "message": "read-only"})

        send = Connection.send
        for code in (errno.EPIPE, errno.ECONNRESET, errno.ENOTCONN):

            def fail_after_request(
                connection: Connection, content: bytes, files: Any = (), code: int = code
            ) -> None:
                if content[:1] == bytes([Kind.ENTRY]):
                    raise OSError(code, "gone")
                send(connection, content, files)

            with (
                self.subTest(errno.errorcode[code]),
                mock.patch.object(Connection, "send", fail_after_request),
                self.assertRaisesRegex(kiln.GuestPermissionError, "read-only"),
            ):
                self.agent(refuse).write_file("/etc/x", b"content")

    def test_a_file_is_written(self) -> None:
        def converse(guest: FakeGuest) -> None:
            guest.expect(Kind.REQUEST, {"write_files": {"path": "/srv/job", "name": ""}})
            guest.expect(Kind.ENTRY, {"path": [], "kind": "file", "mode": 0o700})
            guest.expect(Kind.INPUT, b"x" * MAX_CONTENT_SIZE)
            guest.expect(Kind.INPUT, b"x")
            guest.expect(Kind.INPUT, b"")
            guest.say(Kind.ENDED, {"exited": 0})

        self.agent(converse).write_file("/srv/job", "x" * (MAX_CONTENT_SIZE + 1), mode=0o700)

    def test_a_tree_is_copied_out(self) -> None:
        agent = self.sending(
            b'{"path":[],"kind":"directory","mode":320}',
            b'{"path":["page"],"kind":"file","mode":2541}',
            b"hel",
            b"lo",
            b'{"path":["link"],"kind":"link","target":"/etc","mode":511}',
        )
        for _ in range(2):
            agent.copy_out("/srv/site", self.directory)
        page = self.directory / "site/page"
        self.assertEqual(page.read_text(), "hello")
        self.assertEqual(page.stat().st_mode & 0o7000, 0)
        self.assertEqual((self.directory / "site/link").readlink(), Path("/etc"))

    def test_a_path_can_end_with_a_slash(self) -> None:
        agent = self.sending(b'{"path":[],"kind":"file","mode":420}', b"x")
        for number, ending in enumerate(["", "/", "//", "/.", "/./"]):
            agent.copy_out("/srv/site", f"{self.directory}/copy-{number}{ending}")
            self.assertEqual((self.directory / f"copy-{number}").read_text(), "x")
        silent = self.agent(lambda _: None)
        for name in ("/", ".", "/srv/..", "/srv/../"):
            with self.subTest(name), self.assertRaisesRegex(ValueError, "valid name for a copy"):
                silent.copy_out(name, self.directory)

    def test_a_copy_without_a_file_is_an_error(self) -> None:
        with self.assertRaisesRegex(kiln.AgentError, "sent no file"):
            self.sending().copy_out("/srv/site", self.directory / "copy")

    def test_a_link_cannot_take_the_place_of_the_copy(self) -> None:
        agent = self.sending(b'{"path":[],"kind":"link","target":"/tmp","mode":511}')
        # A second copy to this path would follow the link.
        with self.assertRaisesRegex(kiln.AgentError, "a link in place of the copy"):
            agent.copy_out("/srv/site", self.directory / "copy")
        self.assertFalse((self.directory / "copy").is_symlink())

    def test_the_size_of_a_copy_is_limited(self) -> None:
        file = {"path": [], "kind": "file", "mode": 0o644}
        root = {"path": [], "kind": "directory", "mode": 0o755}
        empty = {**file, "path": ["empty"]}

        def copy(max_size: int, *messages: "bytes | dict[str, Any]") -> None:
            def converse(guest: FakeGuest) -> None:
                guest.expect(Kind.REQUEST, {"read_files": {"path": "/srv/site"}})
                # The client closes the connection when the copy exceeds the limit.
                with client_may_leave():
                    for message in messages:
                        kind = Kind.OUTPUT if isinstance(message, bytes) else Kind.ENTRY
                        guest.say(kind, message)
                    guest.say(Kind.ENDED, {"exited": 0})

            with tempfile.TemporaryDirectory() as directory:
                self.agent(converse).copy_out("/srv/site", directory, max_size=max_size)

        copy(5, file, b"123", b"45")
        copy(8192, root, empty, empty)
        with self.assertRaises(kiln.CopyTooLargeError):
            copy(4, file, b"123", b"45")
        # Each file counts, even if it replaces the previous one.
        with self.assertRaises(kiln.CopyTooLargeError):
            copy(8192, root, empty, empty, empty)

    def test_a_file_name_of_the_guest_cannot_control_a_terminal(self) -> None:
        name = b"a\\u001b[2J\\u009b\\n"
        directory = b'{"path":["%s"],"kind":"directory","mode":493}' % name
        for number, path in enumerate([b'"%s"', b'"%s","b","c"', b'"%s/"']):
            with self.subTest(path):
                file = b'{"path":[' + path % name + b'],"kind":"file","mode":420}'
                with self.assertRaises((kiln.AgentError, OSError)) as raised:
                    self.sending(ROOT, directory, file).copy_out(
                        "/srv/site", self.directory / f"copy-{number}"
                    )
                self.assertNotRegex(str(raised.exception), r"[\x00-\x1f\x7f-\x9f]")

    def test_a_guest_cannot_write_outside_the_copy(self) -> None:
        outside, inside = self.directory / "outside", self.directory / "inside"
        file = b'{"path":["x"],"kind":"file","mode":420}'
        through = b'{"path":["l","x"],"kind":"file","mode":420}'
        far = b'{"path":["l"],"kind":"link","mode":511,"target":"%s"}' % os.fsencode(outside)
        up = b'{"path":["l"],"kind":"link","mode":511,"target":".."}'
        root = b'{"path":[],"kind":"link","mode":511,"target":"%s"}' % os.fsencode(outside)
        for name, messages in {
            "up": [ROOT, b'{"path":["..","x"],"kind":"file","mode":420}', b"x"],
            "slash": [ROOT, b'{"path":["../x"],"kind":"file","mode":420}', b"x"],
            "no name": [ROOT, b'{"path":[""],"kind":"file","mode":420}', b"x"],
            "a number": [ROOT, b'{"path":[1],"kind":"file","mode":420}', b"x"],
            "no path": [ROOT, b'{"kind":"file","mode":420}', b"x"],
            "no tree": [file, b"x"],
            "no file": [ROOT, b"x"],
            "no kind": [ROOT, b'{"path":["x"],"kind":"device","mode":420}'],
            "far link": [ROOT, far, through, b"x"],
            "up link": [ROOT, up, through, b"x"],
            "root link": [root, file, b"x"],
            "replaced root": [ROOT, root],
            "no unicode": [ROOT, b'{"path":["\\ud800"],"kind":"file","mode":420}', b"x"],
            "zero in link": [ROOT, b'{"path":["x"],"kind":"link","mode":511,"target":"a\\u0000b"}'],
        }.items():
            outside.mkdir()
            inside.mkdir()
            with self.subTest(name):
                with self.assertRaises((kiln.AgentError, OSError)):
                    self.sending(*messages).copy_out("/srv/site", inside)
                self.assertEqual(self.names(outside), [])
                self.assertLessEqual(set(self.names(inside)), {"site"})
            subprocess.run(["rm", "-r", str(inside), str(outside)], check=True)
