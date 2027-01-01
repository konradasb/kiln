import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Callable

from fakes import LARGE_SPEC, NOT_FOUND, Answer, FakeTest, Request, refuse_early, vm_document

import kiln

FAKE_KILN = """
import json, os, signal, socket, sys, time
kind, *arguments = sys.argv[1:]
options = dict(argument.split("=", 1) for argument in arguments if "=" in argument)
# An aborted test leaves no process behind for long.
signal.alarm(60)
if kind == "fail":
    sys.exit("error: no KVM")
if kind == "old":
    print("error: unexpected argument '--launch-id'", file=sys.stderr)
    sys.exit(2)
if kind == "sleep":
    time.sleep(60)
if kind == "polite":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(print("asked to end")))
    print("ready", flush=True)
    while True:
        time.sleep(60)
if kind == "slow":
    # Two concurrent launches thus find the socket free.
    time.sleep(0.1)
listener = socket.socket(socket.AF_UNIX)
for _ in range(20):
    # Like Kiln, this waits for a socket in use for a short time.
    try:
        listener.bind(options["--socket"])
        break
    except OSError as error:
        reason = error
        time.sleep(0.01)
else:
    sys.exit(f"error: {reason}")
listener.listen()
# With this variable, the process reports a VM with this name, and ends with its deletion.
vm = os.environ.get("KILN_FAKE_VM")
state = {"state": "running", "panicked": False, "process": {"id": os.getpid()}, "spec": {}}
vms = [{"name": vm, **state}] if vm else []
while True:
    connection = listener.accept()[0]
    request = connection.recv(4096)
    if request.startswith(b"GET /v1/version "):
        formats = {"writes": 1, "reads": [1]}
        version = {"version": "1.2.3", "api": "1.4", "features": [], "snapshot_format": formats}
        body = json.dumps({**version, "launch_id": options.get("--launch-id")})
    elif vm is None and request:
        sys.exit(3)
    else:
        body = json.dumps({"vms": vms})
    head = f"HTTP/1.1 200 X\\r\\nContent-Length: {len(body)}\\r\\n\\r\\n"
    if request:
        connection.send((head + body).encode())
    connection.close()
    if request.startswith(f"DELETE /v1/vms/{vm} ".encode()):
        sys.exit()
"""


def event(number: int, kind: str, **more: object) -> bytes:
    document = {"id": number, "time": "2026-12-23T01:02:03Z", "type": kind, **more}
    return b"data:" + json.dumps(document).encode() + b"\n\n"


def always(answer: Answer) -> Callable[[Request], Answer]:
    return lambda _: answer


class ClientTest(FakeTest):
    def test_requests_belong_to_a_trace(self) -> None:
        span = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        client = self.kiln(always((200, vm_document())))
        traced = client.with_trace_context(span)
        for each in (traced, client, traced.with_trace_context(span + "\r\nX: y")):
            each.pause("web")
        sent = [request.headers.get("traceparent") for request in self.requests]
        self.assertEqual(sent, [span, None, None])

    def test_run_sends_the_spec_and_returns_the_vm(self) -> None:
        client = self.kiln(lambda _: (201, vm_document()))
        vm = client.run(
            kiln.VmSpec(
                boot=kiln.BootSpec(kernel="/vmlinux"),
                memory=kiln.MemorySpec(size="128MiB"),
                disks=[kiln.DiskSpec(path="/root.ext4", read_only=True)],
                vsock=kiln.VsockSpec(socket="/v", host_ports={80: "/w"}),
            )
        )
        self.assertEqual((vm.name, vm.state), ("web", kiln.VmState.RUNNING))
        self.assertEqual(vm.spec.memory.size, "128MiB")
        (request,) = self.requests
        self.assertEqual(request.line, "POST /v1/vms")
        self.assertEqual(request.headers["Content-Type"], "application/json")
        spec = {
            "boot": {"kernel": "/vmlinux"},
            "memory": {"size": "128MiB"},
            "disks": [{"path": "/root.ext4", "read_only": True}],
            "vsock": {"socket": "/v", "host_ports": {"80": "/w"}},
        }
        self.assertEqual(request.body, {"spec": spec, "start": True})

    def test_open_files_replace_paths(self) -> None:
        received: list[list[int]] = []

        def answer(request: Request) -> Answer:
            received.append([os.fstat(file).st_ino for file in request.files])
            return 201, vm_document()

        client = self.kiln(answer)
        with tempfile.TemporaryFile() as disk, tempfile.TemporaryFile() as kernel:
            files = [disk.fileno(), kernel.fileno()]
            files_as_paths = [f"/dev/fd/{file}" for file in files]
            on_disk = files_as_paths[0]
            client.create(
                kiln.VmSpec(
                    boot=kiln.BootSpec(kernel=f"/dev/fd/{kernel.fileno()}"),
                    disks=[kiln.DiskSpec(path=on_disk, layers=["/dev/fd/x"])],
                )
            )
            overrides = kiln.SpecOverrides(disks={"disk0": kiln.DiskOverrides(path=on_disk)})
            client.restore("/snapshot", overrides=overrides)
            client.restore(f"/dev/fd/{kernel.fileno()}")
            client.restore("/snapshot", parents=[on_disk], memory_server=files_as_paths[1])
            layers = [f"{on_disk}/base.layer", "/dev/fd/01/base.layer"]
            overrides = kiln.SpecOverrides(disks={"disk0": kiln.DiskOverrides(layers=layers)})
            client.restore("/snapshot", overrides=overrides)
            snapshot_files = {"/snapshot/state": on_disk, "/snapshot/memory": files_as_paths[1]}
            client.restore("/snapshot", files=snapshot_files)
            self.assertEqual(self.requests[-1].body["snapshot"]["files"], snapshot_files)
            inodes = [os.fstat(file).st_ino for file in sorted(files)]
            of_disk, of_kernel = (os.fstat(file).st_ino for file in files)
            self.assertEqual(received, [inodes, [of_disk], [of_kernel], inodes, [of_disk], inodes])

    def test_an_update_changes_a_running_vm(self) -> None:
        status = {"size": "0B", "actual_size": "1GiB", "guest": {"free": "2MiB"}, "new": 1}
        client = self.kiln(
            lambda request: (200, vm_document() if request.line.startswith("PATCH") else status)
        )
        update = kiln.UpdateVm(
            memory=kiln.MemoryUpdate(size="2GiB"),
            balloon=kiln.BalloonOverrides(size="0B"),
            disks={"disk0": kiln.DiskUpdate(size="20GiB")},
        )
        self.assertEqual(client.update("web", update).name, "web")
        balloon = client.balloon("web")
        self.assertEqual(balloon.actual_size, "1GiB")
        assert balloon.guest is not None
        self.assertEqual((balloon.guest.free, balloon.guest.total), ("2MiB", None))
        first, second = self.requests
        self.assertEqual(first.line, "PATCH /v1/vms/web")
        sizes = {"memory": {"size": "2GiB"}, "balloon": {"size": "0B"}}
        self.assertEqual(first.body, {**sizes, "disks": {"disk0": {"size": "20GiB"}}})
        self.assertEqual(second.line, "GET /v1/vms/web/balloon")

    def test_free_memory_is_reclaimed(self) -> None:
        client = self.kiln(lambda _: (200, {"size": "412MiB", "new": 1}))
        self.assertEqual(client.reclaim_memory("web"), "412MiB")
        self.assertEqual(self.requests[0].line, "POST /v1/vms/web/balloon/reclaim")

    def test_an_empty_allowlist_is_sent(self) -> None:
        client = self.kiln(lambda _: (200, vm_document()))
        client.update("web", kiln.UpdateVm(networks={"net0": kiln.NetworkUpdate(reach=[])}))
        self.assertEqual(self.requests[0].body, {"networks": {"net0": {"reach": []}}})

    def test_metrics_are_text(self) -> None:
        client = self.kiln(lambda _: (200, b"kiln_vm_vcpus 2\n"))
        self.assertEqual(client.metrics(), "kiln_vm_vcpus 2\n")
        self.assertEqual(self.requests[0].line, "GET /v1/metrics")
        client = self.kiln(lambda _: (200, b"\xff"))
        with self.assertRaises(kiln.InvalidResponseError):
            client.metrics()

    def test_a_name_is_one_part_of_the_path(self) -> None:
        client = self.kiln(lambda _: (404, NOT_FOUND))
        with self.assertRaises(kiln.ProblemError) as raised:
            client.stop("../a b?c")
        self.assertEqual(raised.exception.code, kiln.ErrorCode.VM_NOT_FOUND)
        self.assertEqual(raised.exception.problem.status, 404)
        self.assertEqual(str(raised.exception), "There is no VM `web`. (Look.) [KILN-E0302]")
        self.assertEqual(self.requests[0].line, "POST /v1/vms/..%2Fa%20b%3Fc/stop")

    def test_the_id_of_a_device_is_one_part_of_the_path(self) -> None:
        client = self.kiln(lambda _: (404, NOT_FOUND))
        with self.assertRaises(kiln.ProblemError):
            client.remove_share("web", "../a b?c\r\nX: y")
        line = "DELETE /v1/vms/web/shares/..%2Fa%20b%3Fc%0D%0AX%3A%20y"
        self.assertEqual(self.requests[0].line, line)

    def test_a_refusal_arrives_although_the_request_was_not_read(self) -> None:
        connections: list[socket.socket] = []

        def refuse(connection: socket.socket) -> None:
            connections.append(connection)
            refuse_early(connection)

        client = kiln.Client(self.serve(refuse), timeout=10)
        with self.assertRaises(kiln.ProblemError) as raised:
            client.create(LARGE_SPEC)
        self.assertEqual(raised.exception.code, kiln.ErrorCode.REQUEST_TOO_LARGE)
        self.assertEqual(len(connections), 1)

        # Without an answer, the request may have been handled or not.
        with self.assertRaises(kiln.ConnectionLostError):
            kiln.Client(self.serve(lambda _: None), timeout=10).create(LARGE_SPEC)

    def test_the_time_limit_applies_to_an_unread_request(self) -> None:
        is_over = threading.Event()

        def ignore(_: socket.socket) -> None:
            is_over.wait(5)

        client = kiln.Client(self.serve(ignore), timeout=0.1)
        with self.assertRaises(TimeoutError):
            client.create(LARGE_SPEC)
        started = time.monotonic()
        with self.assertRaises(TimeoutError):
            client.wait("web", timeout=3)
        self.assertLess(time.monotonic() - started, 2)
        is_over.set()

    def test_the_timeout_of_the_client_does_not_end_events(self) -> None:
        def report_late(connection: socket.socket) -> None:
            connection.recv(4096)
            connection.sendall(b"HTTP/1.1 200 X\r\nConnection: close\r\n\r\n")
            time.sleep(0.5)
            connection.sendall(event(1, "started"))

        client = kiln.Client(self.serve(report_late), timeout=0.2)
        self.assertEqual([event.id for event in client.events("web")], [1])

    def test_errors_without_a_response_are_distinct(self) -> None:
        with self.assertRaises(kiln.NotConnectedError):
            kiln.Client(self.directory / "nothing").vms()
        vm = vm_document()
        for answer, error in (
            (b"", kiln.ConnectionLostError),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{}", kiln.ConnectionLostError),
            (b"nonsense\r\n\r\n", kiln.InvalidResponseError),
            ((200, b"<html>"), kiln.InvalidResponseError),
            ((200, b"[" * 100_000), kiln.InvalidResponseError),
            ((200, b" " * ((16 << 20) + 1)), kiln.InvalidResponseError),
            ((200, {**vm, "name": 5}), kiln.InvalidResponseError),
            ((200, {**vm, "process": {"id": True}}), kiln.InvalidResponseError),
            ((200, {"name": "web"}), kiln.InvalidResponseError),
        ):
            with self.subTest(str(answer)[:60]), self.assertRaises(error):
                self.kiln(always(answer)).vm("web")

    def test_slow_bytes_do_not_extend_the_timeout(self) -> None:
        def drip(connection: socket.socket) -> None:
            try:
                for _ in range(500):
                    connection.sendall(b"H")
                    time.sleep(0.01)
            except OSError:
                pass

        started = time.monotonic()
        with self.assertRaises(TimeoutError):
            kiln.Client(self.serve(drip), timeout=0.1).vms()
        self.assertLess(time.monotonic() - started, 2)

    def test_events_end_with_the_connection(self) -> None:
        lines = b": hello\n\nid: 5\n" + event(5, "new-kind")
        lines += event(6, "snapshot-progress", snapshot="a1", written="1GiB", size="4GiB")
        lines += event(7, "stopped", stop={"reason": "crashed"})
        client = self.kiln(lambda _: (200, lines))
        first, progress, second = client.events("web", after=4)
        self.assertEqual(progress.type, kiln.EventType.SNAPSHOT_PROGRESS)
        parts = (progress.snapshot, progress.written, progress.size)
        self.assertEqual(parts, ("a1", "1GiB", "4GiB"))
        self.assertEqual((first.id, first.type, first.time.year), (5, "new-kind", 2026))
        self.assertEqual(second.type, kiln.EventType.STOPPED)
        self.assertEqual(second.stop, kiln.Stop(reason=kiln.StopReason.CRASHED))
        self.assertEqual(self.requests[0].headers["Last-Event-ID"], "4")

    def test_an_incomplete_event_is_the_end_of_the_events(self) -> None:
        # The process ended within the second event.
        client = self.kiln(lambda _: (200, event(5, "started") + b'data: {"id":6,"ty'))
        self.assertEqual([received.id for received in client.events("web")], [5])

    def test_a_silent_process_does_not_exceed_the_time_limit(self) -> None:
        present = vm_document([{"id": "data", "path": "/data"}])
        calls: list[Callable[[kiln.Client], object]] = [
            lambda client: client.wait("web", timeout=0.2),
            lambda client: client.remove_disk("web", "data", timeout=0.2),
        ]
        for call in calls:
            is_over = threading.Event()

            def respond(request: Request, is_over: threading.Event = is_over) -> Answer:
                if request.line.endswith("/events"):
                    return 200, event(3, "missed")
                if request.line.startswith("DELETE"):
                    return 202, present
                is_over.wait(5)
                return b""

            socket_path = self.serve(self.kiln_answering(respond))
            with self.assertRaises(TimeoutError):
                # This client has no time limit of its own.
                call(kiln.Client(socket_path))
            is_over.set()

    def test_wait_returns_how_the_vm_ended(self) -> None:
        stop = {"reason": "powered-off"}

        def respond(request: Request) -> Answer:
            if request.line.endswith("/events"):
                return 200, event(3, "stopped", stop=stop)
            return 200, {**vm_document(), "state": "stopped", "stop": stop}

        self.assertEqual(self.kiln(respond).wait("web").reason, kiln.StopReason.POWERED_OFF)

    def test_wait_tolerates_the_end_of_the_process(self) -> None:
        for lost_count, reason in (
            (1, kiln.StopReason.CRASHED),
            (2, kiln.StopReason.POWERED_OFF),
        ):
            answers: list[Answer] = [(200, event(3, "stopped", stop={"reason": "powered-off"}))]
            answers += [b""] * lost_count
            stopped = {**vm_document(), "state": "stopped", "stop": {"reason": "crashed"}}
            answers.append((200, stopped))
            remaining = iter(answers)
            client = self.kiln(lambda _, remaining=remaining: next(remaining))  # type: ignore[misc]
            with self.subTest(lost_count):
                self.assertEqual(client.wait("web").reason, reason)

    def test_the_console_carries_both_directions(self) -> None:
        def serve(connection: socket.socket) -> None:
            self.assertIn(b"Upgrade: kiln-console", connection.recv(4096))
            connection.sendall(b"HTTP/1.1 101 X\r\nUpgrade: kiln-console\r\n\r\nlogin: ")
            connection.sendall(connection.recv(5))

        with kiln.Client(self.serve(serve)).console("web") as console:
            console.sendall(b"root\n")
            output = b""
            while content := console.recv(100):
                output += content
            # Only a request ignores that Kiln has closed the connection.
            with self.assertRaises(BrokenPipeError):
                console.sendall(b"lost\n")
        self.assertEqual(output, b"login: root\n")

    def test_a_migration_connects_the_processes(self) -> None:
        def respond(request: Request) -> Answer:
            if request.files:
                with socket.socket(fileno=os.dup(request.files[0])) as connection:
                    connection.sendall(b"state")
                    self.assertEqual(connection.recv(4, socket.MSG_WAITALL), b"done")
            return 200, vm_document()

        def receive(connection: socket.socket) -> None:
            request = connection.recv(4096)
            self.assertIn(b"POST /v1/migrations ", request)
            self.assertIn(b"Upgrade: kiln-migration", request)
            self.assertIn(b'"name":"web-2"', request)
            connection.sendall(b"HTTP/1.1 101 X\r\nUpgrade: kiln-migration\r\n\r\n")
            self.assertEqual(connection.recv(5, socket.MSG_WAITALL), b"state")
            connection.sendall(b"done")

        source = self.kiln(respond)
        destination = kiln.Client(self.serve(receive), timeout=10)
        overrides = kiln.SpecOverrides(name="web-2")
        vm = source.migrate(
            "web", destination, overrides=overrides, max_pause=0.05, copy_overlays=["root"]
        )
        self.assertEqual(vm.name, "web")
        self.assertEqual(self.requests[1].line, "POST /v1/vms/web/migrations")
        expected = {"connection": {"fd": 0}, "max_pause_ms": 50, "copy_overlays": ["root"]}
        self.assertEqual(self.requests[1].body, expected)

    def cancelled_migration(self, status: int, document: object) -> kiln.Vm:
        """Answers a migration only after its timeout has ended the request.

        With the status 0, the source closes the connection instead.
        """

        def serve(connection: socket.socket) -> None:
            is_migration = b"/migrations " in connection.recv(4096)
            if is_migration:
                self.assertEqual(connection.recv(4096), b"")
                if status == 0:
                    return
            body = json.dumps(document if is_migration else vm_document()).encode()
            head = f"HTTP/1.1 {status if is_migration else 200} X\r\n"
            connection.sendall(f"{head}Content-Length: {len(body)}\r\n\r\n".encode() + body)

        def receive(connection: socket.socket) -> None:
            connection.recv(4096)
            connection.sendall(b"HTTP/1.1 101 X\r\nUpgrade: kiln-migration\r\n\r\n")

        source = kiln.Client(self.serve(serve), timeout=0.5)
        return source.migrate("web", kiln.Client(self.serve(receive), timeout=10))

    def test_a_migration_that_is_cancelled_too_late_has_an_outcome(self) -> None:
        self.assertEqual(self.cancelled_migration(200, vm_document()).name, "web")
        problem = {**NOT_FOUND, "status": 409}
        unknown = kiln.ErrorCode.MIGRATION_OUTCOME_UNKNOWN
        with self.assertRaises(kiln.ProblemError) as raised:
            self.cancelled_migration(409, {**problem, "code": unknown})
        self.assertEqual(raised.exception.code, unknown)
        interrupted = {**problem, "code": kiln.ErrorCode.MIGRATION_INTERRUPTED}
        with self.assertRaises(TimeoutError):
            self.cancelled_migration(409, interrupted)

    def test_a_cancelled_migration_without_a_response_has_an_unknown_outcome(self) -> None:
        with self.assertRaises(kiln.ProblemError) as raised:
            self.cancelled_migration(0, None)
        self.assertEqual(raised.exception.code, kiln.ErrorCode.MIGRATION_OUTCOME_UNKNOWN)
        self.assertIsInstance(raised.exception.__cause__, TimeoutError)

    def test_restore_sends_the_overrides(self) -> None:
        client = self.kiln(lambda _: (201, vm_document()))
        client.restore("/s")
        saved: dict[str, object] = {"path": "/s", "clock": "catch-up"}
        self.assertEqual(self.requests[0].body, {"snapshot": saved, "start": True})
        client.restore(
            "/s",
            parents=["/p"],
            load=kiln.MemoryLoad.EAGER,
            memory_server="/m",
            memory_timeout=3,
            disk_server=kiln.LayerServerSpec(socket="/d", on_timeout=kiln.OnDiskTimeout.STOP),
            clock=kiln.SavedClock.CONTINUE,
            paused=True,
            overrides=kiln.SpecOverrides(
                name="web-2",
                memory=kiln.MemoryOverrides(track_changes=False),
                disks={"disk0": kiln.DiskOverrides(overlay="/o", layers=[])},
            ),
        )
        memory = {"source": "server", "load": "eager", "socket": "/m", "timeout_ms": 3000}
        overrides = {
            "name": "web-2",
            "memory": {"track_changes": False},
            "disks": {"disk0": {"overlay": "/o", "layers": []}},
        }
        saved = {"path": "/s", "parents": ["/p"], "memory": memory, "clock": "continue"}
        saved["disk_server"] = {"socket": "/d", "on_timeout": "stop"}
        self.assertEqual(self.requests[1].body, {"snapshot": {**saved, "overrides": overrides}})


class LaunchTest(FakeTest):
    def launch(self, kind: str, **options: object) -> kiln.Process:
        command = [sys.executable, "-c", FAKE_KILN, kind]
        return kiln.launch(self.directory / "api.sock", command=command, **options)  # type: ignore[arg-type]

    def test_launch_returns_once_kiln_serves(self) -> None:
        with self.launch("work") as process:
            with self.assertRaisesRegex(kiln.LaunchError, "another process already listens"):
                self.launch("work")
            with self.assertRaises(kiln.ConnectionLostError):
                process.vms()
            self.assertEqual(process.process.wait(), 3)

    @unittest.skipUnless(sys.platform == "linux", "macOS refuses a connection to a busy process")
    def test_launch_recognises_a_busy_process(self) -> None:
        with (
            socket.socket(socket.AF_UNIX) as listener,
            socket.socket(socket.AF_UNIX) as waiting,
        ):
            path = str(self.directory / "api.sock")
            listener.bind(path)
            listener.listen(0)
            waiting.connect(path)
            with self.assertRaisesRegex(kiln.LaunchError, "another process already listens"):
                self.launch("fail")

    def test_launch_waits_for_the_socket_of_a_killed_process(self) -> None:
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(str(self.directory / "api.sock"))
            listener.listen()
            end = threading.Timer(0.1, listener.close)
            end.start()
            with self.assertRaisesRegex(kiln.LaunchError, "no KVM$"):
                self.launch("fail")
            end.join()

    def test_kill_also_ends_kiln_behind_a_wrapper(self) -> None:
        # A shell does not pass a signal on. Without a VM, the wrapper must do so.
        for script, vm in (
            ('"$0" "$@" & wait', "web"),
            ('trap \'kill $!\' TERM; "$0" "$@" & wait; wait', ""),
            ('exec "$0" "$@"', "web"),
        ):
            path = self.directory / f"{len(script)}.sock"
            command = ["/bin/sh", "-c", script, sys.executable, "-c", FAKE_KILN, "work"]
            environment = {**os.environ, "KILN_FAKE_VM": vm}
            with (
                self.subTest(script=script),
                kiln.launch(path, command=command, env=environment) as process,
            ):
                self.assertEqual(len(process.vms()), 1 if vm else 0)
                process.kill()
                with (
                    socket.socket(socket.AF_UNIX) as connection,
                    self.assertRaises(ConnectionRefusedError),
                ):
                    connection.connect(str(path))

    def test_launch_reports_the_error(self) -> None:
        with self.assertRaisesRegex(kiln.LaunchError, "ended with code 1: error: no KVM$"):
            self.launch("fail")
        with self.assertRaisesRegex(kiln.LaunchError, "in time$"):
            self.launch("sleep", patience=0.1, stdout=subprocess.DEVNULL)

    def test_one_of_two_concurrent_launches_fails(self) -> None:
        processes: list[kiln.Process] = []
        errors: list[str] = []

        def launch() -> None:
            try:
                processes.append(self.launch("slow"))
            except kiln.LaunchError as error:
                errors.append(str(error))

        threads = [threading.Thread(target=launch) for _ in range(2)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        for process in processes:
            process.kill()
        self.assertEqual((len(processes), len(errors)), (1, 1))
        self.assertIn("another process already listens", errors[0])

    def test_launch_fails_with_an_old_program(self) -> None:
        expected = "the version of this package or a later one: error: unexpected argument"
        with self.assertRaisesRegex(kiln.LaunchError, expected):
            self.launch("old")

    def test_a_failed_launch_asks_the_process_to_end(self) -> None:
        # The process behind a wrapper, such as sudo, would otherwise remain and serve at the
        # socket.
        output = self.directory / "output"
        with (
            output.open("wb") as file,
            self.assertRaisesRegex(kiln.LaunchError, "in time$"),
        ):
            self.launch("polite", patience=2, stdout=file)
        self.assertEqual(output.read_text(), "ready\nasked to end\n")

    def test_launch_reports_a_missing_program(self) -> None:
        with self.assertRaisesRegex(kiln.LaunchError, "cannot start /missing: ") as raised:
            kiln.launch(self.directory / "api.sock", command=["/missing"])
        self.assertIsInstance(raised.exception.__cause__, FileNotFoundError)

    def test_launch_refuses_a_socket_that_no_client_can_reach(self) -> None:
        # In the jail, the path is short enough for Kiln.
        jail = kiln.Jail(root=self.directory / ("x" * 110), user=1000)
        command = [sys.executable, "-c", FAKE_KILN, "sleep"]
        with self.assertRaisesRegex(kiln.LaunchError, "bytes exceeds the limit"):
            kiln.launch_in_jail(jail, command=command, patience=0.5, stdout=subprocess.DEVNULL)

    def test_a_socket_can_begin_with_a_hyphen(self) -> None:
        command = [sys.executable, "-c", "import sys; sys.exit(' '.join(sys.argv[1:]))"]
        expected = "serve --socket=-web.sock --launch-id=[0-9a-f]{16}$"
        with self.assertRaisesRegex(kiln.LaunchError, expected):
            kiln.launch("-web.sock", command=command)


class JailTest(unittest.TestCase):
    def test_a_jail_is_converted_to_arguments(self) -> None:
        jail = kiln.Jail(
            root="/srv/web",
            user=1000,
            group=36,
            socket="/api.sock",
            network_namespace="/run/netns/web",
            control_group="kiln/web",
            control_group_limits={"memory.max": "1G", "pids.max": "64"},
            open_files=512,
            file_size="10GiB",
        )
        expected = (
            "jail --root=/srv/web --user 1000:36 --socket=/api.sock "
            "--network-namespace=/run/netns/web --cgroup=kiln/web "
            "--cgroup-limit memory.max=1G --cgroup-limit pids.max=64 "
            "--open-files 512 --file-size 10GiB"
        )
        self.assertEqual(" ".join(jail.arguments()), expected)
        expected = "jail --root=/srv/web --user 1000 --socket=/run/api.sock"
        self.assertEqual(" ".join(kiln.Jail(root="/srv/web", user=1000).arguments()), expected)

    def test_a_path_in_a_jail_is_below_its_root(self) -> None:
        jail = kiln.Jail(root="/srv/web", user=1000)
        for path, expected in (
            ("/run/api.sock", "/srv/web/run/api.sock"),
            ("disk", "/srv/web/disk"),
            ("/", "/srv/web"),
            ("/../../etc/shadow", "/srv/web/etc/shadow"),
        ):
            self.assertEqual(str(jail.path(path)), expected)


class SizeTest(unittest.TestCase):
    def test_sizes_are_text(self) -> None:
        for text, size in (("0B", 0), ("4KiB", 4096), ("1536 MiB", 1536 << 20), ("2TiB", 2 << 40)):
            self.assertEqual(kiln.parse_size(text), size)
        for text in ("", "MiB", "-1B", "1", "1MB", "1.5GiB", "1iB"):
            with self.subTest(text), self.assertRaises(ValueError):
                kiln.parse_size(text)
