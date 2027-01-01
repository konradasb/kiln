import contextlib
import dataclasses
import errno
import fcntl
import json
import os
import signal
import socket
import stat
import sys
import threading
import unittest
from functools import partial
from pathlib import Path
from unittest import mock

from fakes import NOT_FOUND, Answer, FakeTest, Request, overlay_header, vm_document

import kiln
from kiln._overlay_header import check_overlay
from kiln._vfio import find_vfio_files
from kiln._vhost import open_vhost, without_unaccepted_vhost

SNAPSHOT = {
    "id": "s2",
    "kiln": "1.0.0",
    "architecture": "x86_64",
    "created": "2026-12-23T01:02:03Z",
    "memory_size": "128MiB",
}


class SnapshotTest(FakeTest):
    def test_the_client_creates_the_files_of_a_snapshot(self) -> None:
        disks = [
            {"id": "a", "path": "/a", "overlay": "/a.o"},
            {"id": "b", "path": "/b"},
            {"id": "c", "path": "/c", "temporary_overlay": "/tmp"},
        ]

        def respond(request: Request) -> Answer:
            if request.line.startswith("GET"):
                return 200, vm_document(disks)
            for position in range(len(request.files)):
                request.write(position, b"content")
            return 201, SNAPSHOT

        directory = self.directory / "snapshot"
        client = self.kiln(respond)
        snapshot = client.snapshot("web", directory, changes_since="s1", with_disks=True)
        self.assertEqual((snapshot.id, snapshot.created.minute), ("s2", 2))
        names = ["changed-pages", "disk-a", "disk-c", "memory", "state"]
        self.assertEqual(self.names(directory), names)
        self.assertEqual((directory / "disk-c").read_bytes(), b"content")
        self.assertEqual(stat.S_IMODE(directory.stat().st_mode), 0o700)
        expected = {
            "state": {"fd": 0},
            "memory": {"fd": 1},
            "incremental": {"parent": "s1", "changed_pages": {"fd": 2}},
            "disks": {"a": {"fd": 3}, "c": {"fd": 4}},
        }
        self.assertEqual(self.requests[1].body, expected)

    def test_a_snapshot_stream_goes_to_a_pipe(self) -> None:
        disks = [
            {"id": "a", "path": "/a", "overlay": "/a.o"},
            {"id": "c", "path": "/c", "temporary_overlay": "/tmp"},
        ]

        def respond(request: Request) -> Answer:
            if request.line.startswith("GET"):
                return 200, vm_document(disks)
            request.write(0, b"content")
            return 201, SNAPSHOT

        reader, writer = os.pipe()
        with open(reader, "rb", buffering=0) as output, open(writer, "wb") as file:
            snapshot = self.kiln(respond).stream_snapshot("web", file, changes_since="s1")
            self.assertEqual(output.read(100), b"content")
        self.assertEqual(snapshot.id, "s2")
        stream = {"fd": 0, "parent": "s1", "disks": ["c"]}
        self.assertEqual(self.requests[1].body, {"stream": stream})

    def test_a_failed_snapshot_leaves_no_files(self) -> None:
        astray = [{"id": "a/../../b", "path": "/a", "temporary_overlay": "/tmp"}]
        for disks, error in (([], kiln.ProblemError), (astray, kiln.InvalidResponseError)):

            def respond(request: Request, disks: list[dict[str, str]] = disks) -> Answer:
                if request.line.startswith("GET"):
                    return 200, vm_document(disks)
                return 404, NOT_FOUND

            with self.assertRaises(error):
                self.kiln(respond).snapshot("web", self.directory / "snapshot")
            self.assertEqual(self.names(), [])

    def test_a_disk_id_that_is_no_file_name_is_refused(self) -> None:
        disks: list[dict[str, str]] = []
        client = self.kiln(lambda _: (200, vm_document(disks)))
        for disk_id in ("", "/../../other", "a/b", "a\0b", "a" * 201, "\ud800"):
            disks[:] = [{"id": disk_id, "path": "/a", "temporary_overlay": "/tmp"}]
            # The directory cannot be created, so an attempt would fail with another error.
            with self.subTest(disk_id), self.assertRaises(kiln.InvalidResponseError):
                client.snapshot("web", "/nothing/snapshot")

    def test_too_many_disks_are_refused_before_their_files_are_created(self) -> None:
        disk = {"id": "disk0", "path": "/root", "temporary_overlay": "/nothing"}
        client = self.kiln(lambda _: (200, vm_document([disk] * 253)))
        # The first attempt to create a file would fail.
        with self.assertRaisesRegex(ValueError, "the maximum is 253"):
            client.snapshot("web", "/nothing/snapshot")
        with self.assertRaisesRegex(ValueError, "the maximum is 253"):
            client.fork("web", [])

    def test_an_interrupted_snapshot_leaves_no_files(self) -> None:
        is_over = threading.Event()
        client_thread = threading.get_ident()
        # Python ignores Ctrl-C if its parent does, as a shell script does for background jobs.
        handler = signal.signal(signal.SIGINT, signal.default_int_handler)
        self.addCleanup(signal.signal, signal.SIGINT, handler)

        def respond(request: Request) -> Answer:
            if request.line.startswith("GET"):
                return 200, vm_document()
            # Ctrl-C while the client waits for the response.
            signal.pthread_kill(client_thread, signal.SIGINT)
            is_over.wait(10)
            return b""

        with self.assertRaises(KeyboardInterrupt):
            self.kiln(respond).snapshot("web", self.directory / "snapshot")
        is_over.set()
        self.assertEqual(self.names(), [])

    def test_a_dump_is_a_new_private_file(self) -> None:
        answers: list[Answer] = [(201, {"kernel": "6.18.53"}), (404, NOT_FOUND)]

        def respond(request: Request) -> Answer:
            request.write(0, b"content")
            return answers.pop(0)

        client = self.kiln(respond)
        path = self.directory / "web.core"
        self.assertEqual(client.create_dump("web", path).kernel, "6.18.53")
        self.assertEqual(self.requests[0].body, {"file": {"fd": 0}})
        self.assertEqual(path.read_bytes(), b"content")
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
        with self.assertRaises(FileExistsError):
            client.create_dump("web", path)
        with self.assertRaises(kiln.ProblemError):
            client.create_dump("web", self.directory / "other.core")
        self.assertFalse((self.directory / "other.core").exists())

    def test_a_working_set_is_added_to_its_snapshot(self) -> None:
        def respond(request: Request) -> Answer:
            if len(self.requests) > 1:
                return 404, NOT_FOUND
            request.write(0, b"pages")
            return 200, {"snapshot": "s1", "read_size": "4KiB", "written_size": "8KiB"}

        state = self.directory / "state"
        state.write_text('{"kiln_snapshot":1,"id":"s1"}\n{}\n')
        client = self.kiln(respond)
        other = self.directory / "other"
        other.write_text("unrelated")
        (self.directory / "working-set.unfinished").symlink_to(other)
        working_set = client.record_working_set("web", self.directory)
        self.assertEqual(other.read_text(), "unrelated")
        other.unlink()
        self.assertEqual(working_set.written_size, "8KiB")
        self.assertEqual(self.requests[0].body, {"snapshot": "s1", "file": {"fd": 0}})
        with self.assertRaises(kiln.ProblemError):
            client.record_working_set("web", self.directory)
        self.assertEqual(self.names(), ["state", "working-set"])
        # The parser of Python 3.11 has a limit for the depth of a document.
        for content in ("{}\n", "[" * 4000):
            state.write_text(content)
            with self.assertRaisesRegex(kiln.KilnError, "is not the state of a snapshot"):
                client.record_working_set("web", self.directory)

    def test_a_working_set_is_never_that_of_a_concurrent_recording(self) -> None:
        answers: list[Answer] = [
            (200, {"snapshot": "s1", "read_size": "4KiB", "written_size": "8KiB"}),
            (404, NOT_FOUND),
        ]
        unfinished = self.directory / "working-set.unfinished"

        def respond(_: Request) -> Answer:
            # Another program begins, and has not written everything yet.
            unfinished.unlink()
            unfinished.write_text("incomplete")
            return answers.pop(0)

        (self.directory / "state").write_text('{"kiln_snapshot":1,"id":"s1"}\n{}\n')
        client = self.kiln(respond)
        for _ in range(2):
            with self.assertRaises(kiln.KilnError):
                client.record_working_set("web", self.directory)
            self.assertEqual(self.names(), ["state", "working-set.unfinished"])


class DeviceTest(FakeTest):
    def test_a_disk_is_added_with_its_files(self) -> None:
        image, overlay = self.directory / "image", self.directory / "overlay"
        image.write_bytes(b"image")

        def respond(request: Request) -> Answer:
            if request.files:
                with self.assertRaises(OSError):
                    request.write(0, b"x")
                request.write(1, b"written")
                self.assertEqual(os.read(request.files[2], 9), b"written")
            return 201, vm_document([{"id": "disk0", "path": "/root"}])

        client = self.kiln(respond)
        client.add_disk("web", kiln.DiskSpec(path=str(image), overlay=str(overlay)))
        request = self.requests[1]
        self.assertEqual(request.line, "PUT /v1/vms/web/disks/disk1")
        self.assertEqual(
            request.body,
            {
                "disk": {"id": "disk1", "path": str(image), "overlay": str(overlay)},
                "image": {"fd": 0},
                "overlay": {"writable": {"fd": 1}, "readable": {"fd": 2}},
            },
        )
        # The next VM continues with the earlier overlay.
        client.add_disk("web", kiln.DiskSpec(id="data", path=str(image), overlay=str(overlay)))
        temporary = kiln.DiskSpec(path=str(image), temporary_overlay=str(self.directory))
        client.add_disk("web", temporary)
        self.assertEqual(self.names(), ["image", "overlay"])

    def test_the_files_of_a_disk_bypass_the_page_cache(self) -> None:
        if sys.platform != "linux":
            self.skipTest("only Linux has O_DIRECT")
        image, overlay = self.directory / "image", self.directory / "overlay"
        image.write_bytes(b"image")
        direct_files = []

        def respond(request: Request) -> Answer:
            flags = [fcntl.fcntl(file, fcntl.F_GETFL) for file in request.files]
            direct_files.append([bool(flag & os.O_DIRECT) for flag in flags])
            return 200, vm_document([{"id": "data", "path": "/data", "direct_io": True}])

        client = self.kiln(respond)
        disk = kiln.DiskSpec(id="new", path=str(image), direct_io=True)
        temporary = dataclasses.replace(disk, temporary_overlay=str(self.directory))
        try:
            client.add_disk("web", dataclasses.replace(disk, overlay=str(overlay)))
            client.add_disk("web", temporary)
        except OSError as error:
            if error.errno == errno.EINVAL:
                self.skipTest("the file system does not support direct I/O")
            raise
        client.use_merged_layer("web", "data", 1, image)
        self.assertEqual(direct_files, [[True] * 3, [True] * 3, [], [True]])

    def test_an_overlay_without_direct_io_leaves_no_file(self) -> None:
        original, flag = os.open, 1 << 40

        def refuse_late(
            path: str, flags: int, mode: int = 0o777, *, dir_fd: int | None = None
        ) -> int:
            """Opens a file like a tmpfs before Linux 6.6, which first creates it."""
            file = original(path, flags & ~flag, mode, dir_fd=dir_fd)
            if flags & flag and "image" not in str(path):
                os.close(file)
                raise OSError(errno.EINVAL, "no direct I/O")
            return file

        image = self.directory / "image"
        image.write_bytes(b"image")
        overlay = str(self.directory / "web.o")
        vm = vm_document([{"id": "disk0", "path": "/root", "overlay": overlay, "direct_io": True}])
        client = self.kiln(lambda _: (200, vm))
        disk = kiln.DiskSpec(path=str(image), overlay=overlay, direct_io=True)
        temporary = dataclasses.replace(disk, overlay=None, temporary_overlay=str(self.directory))
        with (
            mock.patch.object(os, "O_DIRECT", flag, create=True),
            mock.patch.object(os, "open", refuse_late),
        ):
            for new in (disk, temporary):
                with self.assertRaisesRegex(OSError, "no direct I/O"):
                    client.add_disk("web", new)
            Path(overlay).write_bytes(overlay_header())
            with self.assertRaisesRegex(OSError, "no direct I/O"):
                client.fork("web", [kiln.Child("a", str(self.directory / "a.s"))])
        self.assertEqual(self.names(), ["image", "web.o"])

    def test_a_merged_layer_is_sent_as_a_file(self) -> None:
        merged = self.directory / "merged"
        merged.touch()
        client = self.kiln(lambda _: (200, vm_document()))
        client.use_merged_layer("web", "data", 3, merged)
        # The first request reads the spec of the disk.
        request = self.requests[1]
        self.assertEqual(request.line, "PUT /v1/vms/web/disks/data/merged-layer")
        self.assertEqual(request.body, {"count": 3, "path": str(merged), "layer": {"fd": 0}})
        with self.assertRaises(FileNotFoundError):
            client.use_merged_layer("web", "data", 3, self.directory / "nothing")

    def test_layers_without_a_path_are_merged_into_a_new_file(self) -> None:
        answers: list[Answer] = [
            (201, {"listed": 1, "unlisted": 2}),
            (201, {"listed": 1, "unlisted": 0}),
            (404, NOT_FOUND),
        ]

        def respond(request: Request) -> Answer:
            request.write(0, b"layer")
            return answers.pop(0)

        client = self.kiln(respond)
        merged = self.directory / "merged"
        counts = client.merge_unlisted_layers("web", "data", merged)
        self.assertEqual(counts, kiln.LayerCounts(listed=1, unlisted=2))
        request = self.requests[0]
        self.assertEqual(request.line, "POST /v1/vms/web/disks/data/unlisted-layers")
        self.assertEqual(request.body, {"file": {"fd": 0}})
        self.assertEqual(merged.read_bytes(), b"layer")
        with self.assertRaises(FileExistsError):
            client.merge_unlisted_layers("web", "data", merged)
        # Neither an empty result nor an error leaves a file.
        other = self.directory / "other"
        self.assertEqual(client.merge_unlisted_layers("web", "data", other).unlisted, 0)
        with self.assertRaises(kiln.ProblemError):
            client.merge_unlisted_layers("web", "data", other)
        self.assertEqual(self.names(), ["merged"])

    def test_a_refused_disk_leaves_no_overlay(self) -> None:
        image, overlay = self.directory / "image", self.directory / "overlay"
        image.touch()
        disk = kiln.DiskSpec(id="data", path=str(image), overlay=str(overlay))
        with self.assertRaises(kiln.ProblemError):
            self.kiln(lambda _: (404, NOT_FOUND)).add_disk("web", disk)
        self.assertEqual(self.names(), ["image"])
        with self.assertRaisesRegex(OSError, "neither a regular file nor a block device"):
            self.kiln(lambda _: b"").add_disk(
                "web", kiln.DiskSpec(id="data", path=str(self.directory))
            )
        with self.assertRaisesRegex(ValueError, "referenced files"):
            self.kiln(lambda _: b"").add_disk(
                "web", kiln.DiskSpec(id="data", path=str(image), referenced_files=["base.img"])
            )
        # The VM may use the overlay, because its response was lost.
        with self.assertRaises(kiln.ConnectionLostError):
            self.kiln(lambda _: b"").add_disk("web", disk)
        self.assertEqual(self.names(), ["image", "overlay"])

    def test_a_refused_disk_keeps_the_new_overlay_of_another_call(self) -> None:
        image, overlay = self.directory / "image", self.directory / "overlay"
        image.touch()
        disk = kiln.DiskSpec(id="data", path=str(image), overlay=str(overlay))
        answers: list[tuple[Answer, list[str]]] = [
            ((201, vm_document()), ["image", "overlay"]),
            ((404, NOT_FOUND), ["image"]),
        ]
        for answer, names in answers:
            arrived, release = threading.Event(), threading.Event()

            def respond_late(
                _: Request,
                answer: Answer = answer,
                arrived: threading.Event = arrived,
                release: threading.Event = release,
            ) -> Answer:
                arrived.set()
                release.wait(10)
                return answer

            second = self.kiln(respond_late)

            def add(second: kiln.Client = second) -> None:
                with contextlib.suppress(kiln.ProblemError):
                    second.add_disk("web", disk)

            adding = threading.Thread(target=add)

            def refuse(
                _: Request,
                adding: threading.Thread = adding,
                arrived: threading.Event = arrived,
            ) -> Answer:
                # The first call has created the overlay, and the second one opens it.
                adding.start()
                arrived.wait(10)
                return 404, NOT_FOUND

            with self.assertRaises(kiln.ProblemError):
                self.kiln(refuse).add_disk("web", disk)
            self.assertEqual(self.names(), ["image", "overlay"])
            release.set()
            adding.join()
            self.assertEqual(self.names(), names)
            overlay.unlink(missing_ok=True)

    def test_a_disk_without_a_request_leaves_no_overlay(self) -> None:
        image, overlay = self.directory / "image", self.directory / "overlay"
        image.touch()
        disk = kiln.DiskSpec(id="data", path=str(image), overlay=str(overlay))
        client = kiln.Client(self.directory / "socket")
        # Linux continues to connect while the accept queue of the process is full.
        for reason in (TimeoutError, KeyboardInterrupt):
            with (
                self.subTest(reason),
                mock.patch("kiln._connection._connect", side_effect=reason),
                self.assertRaises(reason),
            ):
                client.add_disk("web", disk)
            self.assertEqual(self.names(), ["image"])

    @unittest.skipUnless(sys.platform == "linux", "requires SOCK_SEQPACKET")
    def test_a_disk_is_added_with_a_connection_to_its_server(self) -> None:
        path, overlay = self.directory / "server", self.directory / "overlay"
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        self.addCleanup(listener.close)
        listener.bind(str(path))
        listener.listen()
        disk = kiln.DiskSpec(
            id="data",
            path=str(path),
            overlay=str(overlay),
            server=kiln.DiskServerSpec(image="debian", timeout_ms=50),
        )

        def respond(request: Request) -> Answer:
            with socket.socket(fileno=os.dup(request.files[0])) as passed:
                self.assertFalse(os.get_blocking(passed.fileno()))
                self.assertEqual(passed.recv(100), b"answer")
            self.assertTrue(os.path.samestat(os.fstat(request.files[1]), self.directory.stat()))
            return 201, vm_document()

        # The first connection gets no answer, so nothing is sent to the VM.
        with self.assertRaisesRegex(TimeoutError, "did not answer within 50 ms"):
            self.kiln(respond).add_disk("web", disk)
        listener.accept()[0].close()
        self.assertEqual((self.names(), self.requests), (["server"], []))

        def serve() -> None:
            connection, _ = listener.accept()
            with connection:
                hello = {"versions": [1], "image": "debian"}
                self.assertEqual(json.loads(connection.recv(1000)), {"hello": hello})
                connection.send(b"answer")

        server = threading.Thread(target=serve)
        server.start()
        disk.server = kiln.DiskServerSpec(image="debian", timeout_ms=10_000)
        self.kiln(respond).add_disk("web", disk)
        server.join()
        body = self.requests[0].body
        self.assertEqual((body["image"], body["server_directory"]), ({"fd": 0}, {"fd": 1}))
        self.assertEqual(body["overlay"], {"writable": {"fd": 2}, "readable": {"fd": 3}})

    def test_an_open_network_is_added(self) -> None:
        device = os.open(self.directory / "tap", os.O_RDWR | os.O_CREAT)
        self.addCleanup(os.close, device)
        client = self.kiln(lambda _: (201, vm_document()))
        files = [device, device]
        backend = kiln.ChildNetwork(device=device, other_queues=[device], vhost=files, mtu=9000)
        client.add_network("web", kiln.NetworkSpec(id="lan", queues=2, vhost=True), backend)
        request = self.requests[0]
        self.assertEqual(request.line, "PUT /v1/vms/web/networks/lan")
        self.assertEqual(
            request.body,
            {
                "network": {"id": "lan", "queues": 2, "vhost": True},
                "device": {"fd": 0},
                "other_queues": [{"fd": 1}],
                "vhost": [{"fd": 2}, {"fd": 3}],
                "mtu": 9000,
            },
        )
        with self.assertRaises(ValueError):
            client.add_network("web", kiln.NetworkSpec(id="lan"))

    @unittest.skipUnless(sys.platform == "linux", "requires O_PATH")
    def test_a_vhost_user_device_is_added(self) -> None:
        path = str(self.directory / "socket")
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(listener.close)
        listener.bind(path)
        listener.listen()

        def respond(request: Request) -> Answer:
            if request.files:
                self.assertFalse(os.get_blocking(request.files[0]))
                self.assertTrue(os.path.samestat(os.fstat(request.files[1]), self.directory.stat()))
            return 200, vm_document()

        client = self.kiln(respond)
        client.add_vhost_user("web", kiln.VhostUserSpec(type=kiln.VhostUserType.BLOCK, socket=path))
        self.assertEqual(self.requests[1].line, "PUT /v1/vms/web/vhost-user/vhost0")
        expected = {
            "vhost_user": {"id": "vhost0", "type": "block", "socket": path},
            "connection": {"fd": 0},
            "directory": {"fd": 1},
        }
        self.assertEqual(self.requests[1].body, expected)
        client.remove_vhost_user("web", "vhost0")
        self.assertEqual(self.requests[2].line, "DELETE /v1/vms/web/vhost-user/vhost0")
        with self.assertRaises(FileNotFoundError):
            missing = kiln.VhostUserSpec(
                id="disk", type=kiln.VhostUserType.BLOCK, socket=f"{path}.none"
            )
            client.add_vhost_user("web", missing)

    def test_a_pmem_device_is_added(self) -> None:
        flags: list[int] = []

        def respond(request: Request) -> Answer:
            flags.extend(fcntl.fcntl(file, fcntl.F_GETFL) for file in request.files)
            return 200, vm_document()

        client = self.kiln(respond)
        image = self.directory / "image"
        image.write_text("image")
        path = str(image)
        client.add_pmem("web", kiln.PmemSpec(id="tools", path=path))
        client.add_pmem("web", kiln.PmemSpec(path=path, read_only=True))
        added = self.requests[0], self.requests[2]
        lines = [request.line for request in added]
        self.assertEqual(lines, [f"PUT /v1/vms/web/pmem/{name}" for name in ("tools", "pmem0")])
        expected = {"pmem": {"id": "tools", "path": path}, "image": {"fd": 0}}
        self.assertEqual(added[0].body, expected)
        self.assertEqual([flag & os.O_ACCMODE for flag in flags], [os.O_RDWR, os.O_RDONLY])
        client.remove_pmem("web", "tools")
        self.assertEqual(self.requests[3].line, "DELETE /v1/vms/web/pmem/tools")
        with self.assertRaises(FileNotFoundError):
            client.add_pmem("web", kiln.PmemSpec(id="tools", path=f"{path}.none"))

    def test_a_shared_directory_is_added(self) -> None:
        flags: list[int] = []

        def respond(request: Request) -> Answer:
            flags.extend(fcntl.fcntl(file, fcntl.F_GETFL) for file in request.files)
            return 200, vm_document()

        client = self.kiln(respond)
        path = str(self.directory)
        client.add_share("web", kiln.ShareSpec(tag="src", path=path))
        client.add_share("web", kiln.ShareSpec(path=path, read_only=True))
        added = self.requests[0], self.requests[2]
        lines = [request.line for request in added]
        self.assertEqual(lines, [f"PUT /v1/vms/web/shares/{tag}" for tag in ("src", "share0")])
        expected = {"share": {"tag": "src", "path": path}, "directory": {"fd": 0}}
        self.assertEqual(added[0].body, expected)
        self.assertEqual([flag & os.O_APPEND for flag in flags], [os.O_APPEND, 0])
        client.remove_share("web", "src")
        self.assertEqual(self.requests[3].line, "DELETE /v1/vms/web/shares/src")
        with self.assertRaises(FileNotFoundError):
            client.add_share("web", kiln.ShareSpec(tag="src", path=f"{path}/none"))

    def test_the_files_of_a_host_device_are_found(self) -> None:
        device = self.directory / "sys/bus/pci/devices/0000:01:00.0"
        with self.assertRaisesRegex(OSError, "has no PCI device"):
            find_vfio_files("01:00.0", self.directory)
        device.mkdir(parents=True)
        with self.assertRaisesRegex(OSError, "is not bound"):
            find_vfio_files("01:00.0", self.directory)
        (device / "driver").symlink_to("../vfio-pci")
        with self.assertRaisesRegex(OSError, "has no IOMMU group"):
            find_vfio_files("01:00.0", self.directory)
        (device / "iommu_group").symlink_to("../groups/7")
        (device / "vfio-dev/vfio3").mkdir(parents=True)
        files = find_vfio_files("0000:01:00.0", self.directory)
        dev = self.directory / "dev"
        self.assertEqual(files, (dev / "vfio/7", dev / "vfio/vfio", 7))
        (dev / "vfio/devices/vfio3").mkdir(parents=True)
        (dev / "iommu").touch()
        files = find_vfio_files("01:00.0", self.directory)
        self.assertEqual(files, (dev / "vfio/devices/vfio3", dev / "iommu", None))
        absent = kiln.HostDeviceSpec(id="nic", address="ffff:ff:1f.7")
        with self.assertRaisesRegex(OSError, "has no PCI device"):
            self.kiln(lambda _: (201, vm_document())).add_host_device("web", absent)
        self.assertEqual(self.requests, [])

    def test_a_pci_address_has_one_canonical_text(self) -> None:
        for text, canonical in (
            ("0000:01:00.0", "0000:01:00.0"),
            ("01:00.0", "0000:01:00.0"),
            ("00000000:01:00.0", "0000:01:00.0"),
            ("0000:C1:1F.7", "0000:c1:1f.7"),
            ("10000:e1:00.0", "10000:e1:00.0"),
        ):
            device = self.directory / "sys/bus/pci/devices" / canonical
            device.mkdir(parents=True, exist_ok=True)
            # The device exists, but has no driver. The file system of macOS ignores the case, but
            # the error contains the address.
            with (
                self.subTest(text),
                self.assertRaisesRegex(OSError, f"device {canonical} is not bound"),
            ):
                find_vfio_files(text, self.directory)
        for text in (
            *("", "01:00", "1:00.0", "01:20.0", "01:00.8", "+1:00.0", "000:01:00.0"),
            *("0000:01:00.00", "0:0000:01:00.0", "0000:01:00.0/../../x", "eth0"),
        ):
            with self.subTest(text), self.assertRaisesRegex(ValueError, "is not the address"):
                find_vfio_files(text, self.directory)

    def test_a_new_and_a_restored_vm_get_networks(self) -> None:
        files = [os.open(self.directory / name, os.O_RDWR | os.O_CREAT) for name in "abc"]
        for file in files:
            self.addCleanup(os.close, file)
        rules, device, kernel = files
        received = []

        def answer(request: Request) -> Answer:
            received.append([os.fstat(file).st_ino for file in request.files])
            return 201, vm_document()

        client = self.kiln(answer)
        network = kiln.ChildNetwork(device=device, rules=rules, mtu=1500, address="10.1.2.3")
        client.run(
            kiln.VmSpec(boot=kiln.BootSpec(kernel=f"/dev/fd/{kernel}")), networks={"net0": network}
        )
        client.restore("/snapshot", networks={"net0": network})
        numbers = [kernel + 1, 0]
        for request, first in zip(self.requests, numbers, strict=True):
            body = {"mtu": 1500, "address": "10.1.2.3"}
            files_of_network = {"device": {"fd": first}, "rules": {"fd": first + 1}}
            self.assertEqual(request.body["networks"], {"net0": {**body, **files_of_network}})
        # The files are in ascending order of the numbers.
        inodes = [os.fstat(file).st_ino for file in (kernel, device, rules)]
        self.assertEqual(received, [inodes, inodes[1:]])
        network = kiln.ChildNetwork(tap="tap0")
        with self.assertRaisesRegex(ValueError, "network card net0"):
            client.create(kiln.VmSpec(boot=kiln.BootSpec()), networks={"net0": network})

    def test_a_removal_waits_for_the_guest(self) -> None:
        def respond(_: Request) -> Answer:
            data = [{"id": "data", "path": "/data"}]
            return 200, vm_document(data if len(self.requests) < 3 else [])

        self.kiln(respond).remove_disk("web", "data")
        lines = [request.line for request in self.requests]
        get = "GET /v1/vms/web"
        self.assertEqual(lines, ["DELETE /v1/vms/web/disks/data", get, get])
        client = self.kiln(lambda _: (200, vm_document([{"id": "data", "path": "/data"}])))
        with self.assertRaisesRegex(TimeoutError, "has not released data"):
            client.remove_disk("web", "data", timeout=0)

    def test_a_removal_reports_lost_writes(self) -> None:
        problem = {"code": "KILN-E0104", "title": "t", "status": 507, "type": "u", "detail": "full"}
        document = {**vm_document([]), "lost_writes": {"data": problem}}
        client = self.kiln(lambda _: (200, document))
        with self.assertRaisesRegex(kiln.ProblemError, "full") as raised:
            client.remove_disk("web", "data")
        self.assertEqual(raised.exception.code, kiln.ErrorCode.HOST_EXHAUSTED)
        # A tag and the ID of a disk can be the same.
        client.remove_share("web", "data")
        client.remove_disk("web", "other")


class ForkTest(FakeTest):
    def setUp(self) -> None:
        super().setUp()
        (self.directory / "web.o.1").write_bytes(overlay_header())
        self.vm = vm_document(
            [
                {"id": "disk0", "path": "/root", "overlay": self.path("web.o.1")},
                {"id": "disk1", "path": "/data", "temporary_overlay": str(self.directory)},
            ]
        )

    def path(self, name: str) -> str:
        return str(self.directory / name)

    def forkable(self, answer: Answer) -> kiln.Client:
        def respond(request: Request) -> Answer:
            if request.line.startswith("GET"):
                return 200, self.vm
            for child in request.body.get("children", []) if request.body else []:
                # A layer is read-only, and is the same file as the writable one.
                overlay = child["disks"]["disk1"]
                with self.assertRaises(OSError):
                    request.write(overlay["readable"]["fd"], b"x")
                request.write(overlay["writable"]["fd"], b"x")
                self.assertEqual(os.read(request.files[overlay["readable"]["fd"]], 9), b"x")
            return answer

        return self.kiln(respond)

    def test_a_fork_gets_sockets_and_overlays(self) -> None:
        problem = {**NOT_FOUND, "code": "KILN-E0104"}
        children = [{"name": "a", "process": {"id": 8}}, {"name": "b", "problem": problem}]
        client = self.forkable((201, {"vm": self.vm, "children": children}))
        device = os.open(self.path("tap"), os.O_RDWR | os.O_CREAT)
        self.addCleanup(os.close, device)
        files = [device, device]
        network = kiln.ChildNetwork(device=device, other_queues=[device], vhost=files, mtu=1500)
        path = self.path
        forks = client.fork(
            "web",
            [
                kiln.Child(
                    "a", path("a.s"), vsock=path("a.v"), stdout=device, networks={"net0": network}
                ),
                kiln.Child(
                    "b",
                    path("b.s"),
                    vsock=path("b.v"),
                    cid=9,
                    disks={"disk0": kiln.Overlay(path("b.o"))},
                ),
            ],
            paused=True,
        )
        first, second = forks.children
        self.assertEqual((first.process, first.error), (kiln.HostProcess(id=8), None))
        self.assertEqual(second.error and second.error.code, kiln.ErrorCode.HOST_EXHAUSTED)
        # The VM kept its overlay, and child b does not exist.
        self.assertEqual(self.names(), ["a.s", "a.v", "tap", "web.o.1", "web.o.3"])
        with socket.socket(socket.AF_UNIX) as stale, self.assertRaises(ConnectionRefusedError):
            # The listener is closed, because the fake process closed its descriptor.
            stale.connect(path("a.s"))

        body = self.requests[1].body
        self.assertNotIn("start", body)
        a, b = body["children"]
        self.assertEqual(body["disks"]["disk0"]["overlay"], path("web.o.2"))
        self.assertEqual(body["disks"]["disk1"]["temporary_overlay"], str(self.directory))
        self.assertEqual(a["disks"]["disk0"]["overlay"], path("web.o.3"))
        network = a["networks"]["net0"]
        self.assertEqual(network["mtu"], 1500)
        later = [{"fd": network["device"]["fd"] + offset} for offset in (1, 2, 3)]
        self.assertEqual([*network["other_queues"], *network["vhost"]], later)
        self.assertEqual((b["vsock"]["socket"], b["vsock"]["cid"]), (path("b.v"), 9))
        self.assertEqual(b["disks"]["disk0"]["overlay"], path("b.o"))
        self.assertEqual(len(self.requests[1].files), 21)

    def test_an_old_process_gets_no_files_of_vhost_net(self) -> None:
        self.vm["spec"]["networks"] = [{"id": "net0", "tap": "tap0", "vhost": True}]
        vm = self.forkable(b"").vm("web")

        def version(api: str) -> kiln.Version:
            formats = kiln.SnapshotFormats(writes=3, reads=[3])
            return kiln.Version(version="1", api=api, features=[], snapshot_format=formats)

        for api, accepts in [("1.3", False), ("1.4", True), ("1.10", True), ("", False)]:
            parent = without_unaccepted_vhost(vm, partial(version, api))
            self.assertEqual(parent.spec.networks[0].vhost, accepts, api)

    def test_a_fork_asks_for_the_version_if_a_card_has_vhost(self) -> None:
        device = os.open(self.path("tap"), os.O_RDWR | os.O_CREAT)
        self.addCleanup(os.close, device)
        child = kiln.Child(
            "a", self.path("a.s"), networks={"net0": kiln.ChildNetwork(device=device, mtu=1500)}
        )
        for vhost in (False, True):
            self.vm["spec"]["networks"] = [{"id": "net0", "tap": "tap0", "vhost": vhost}]
            client = self.forkable((404, NOT_FOUND))
            self.requests.clear()
            # The fake process answers with a VM instead of a version.
            with self.assertRaises(kiln.KilnError):
                client.fork("web", [child])
            lines = [request.line for request in self.requests]
            self.assertEqual("GET /v1/version" in lines, vhost, lines)

    def test_a_fork_needs_a_place_for_the_overlay_of_a_passed_one(self) -> None:
        for field in ("overlay", "temporary_overlay"):
            self.vm = vm_document([{"id": "disk0", "path": "/root", field: "/dev/fd/5"}])
            with self.assertRaisesRegex(ValueError, "location of a new one"):
                self.forkable(b"").fork("web", [kiln.Child("a", self.path("a.s"))])
            self.assertEqual(self.names(), ["web.o.1"])

    def test_a_fork_creates_no_file_beside_one_that_is_no_overlay(self) -> None:
        valid = overlay_header()
        contents = {
            "empty": b"",
            "short": valid[:4095],
            "text": b"[Unit]\n" * 1000,
            "version": overlay_header(3),
            "fields": overlay_header(1)[:64] + b"\x08" + bytes(4031),
            "state": valid[:12] + b"\x04" + valid[13:],
        }
        for name, content in contents.items():
            (self.directory / name).write_bytes(content)
        os.mkfifo(self.path("pipe"))
        names = self.names()
        for name in [*contents, "pipe", "missing", ".", "a\0b"]:
            with self.subTest(name):
                overlay = self.path(name)
                self.vm = vm_document([{"id": "disk0", "path": "/root", "overlay": overlay}])
                with self.assertRaisesRegex(kiln.KilnError, "location of the new overlay"):
                    self.forkable(b"").fork("web", [kiln.Child("a", self.path("a.s"))])
                self.assertEqual(self.names(), names)
        self.assertEqual({request.line for request in self.requests}, {"GET /v1/vms/web"})
        for version in (1, 2):
            (self.directory / "valid").write_bytes(overlay_header(version))
            check_overlay(self.path("valid"))

    def test_a_fork_refuses_an_overlay_for_an_unknown_disk(self) -> None:
        self.vm = vm_document([{"id": "plain", "path": "/data"}])
        overlay = kiln.Overlay(path=self.path("o"))
        for disk in ("disk9", "plain"):
            child = kiln.Child("a", self.path("a.s"), disks={disk: overlay})
            for children, overlays in (([child], {}), ([], {disk: overlay})):
                with self.assertRaisesRegex(ValueError, f"no disk {disk} with an overlay"):
                    self.forkable(b"").fork("web", children, overlays=overlays)
        self.assertEqual(self.names(), ["web.o.1"])
        self.assertEqual({request.line for request in self.requests}, {"GET /v1/vms/web"})

    def test_a_child_has_a_process_or_an_error(self) -> None:
        client = self.forkable((201, {"vm": self.vm, "children": [{"name": "a"}]}))
        with self.assertRaises(kiln.InvalidResponseError):
            client.fork("web", [kiln.Child("a", self.path("a.s"), vsock=self.path("a.v"))])
        self.assertEqual(self.names(), ["web.o.1"])

    def test_the_number_of_queues_is_limited(self) -> None:
        with (
            mock.patch.object(os, "open", return_value=-1) as opened,
            mock.patch.object(os, "close"),
            self.assertRaises(ValueError),
        ):
            open_vhost(kiln.NetworkSpec(id="net0", queues=100_000, vhost=True))
        self.assertEqual(opened.call_count, 0)

    def test_a_fork_by_a_busy_parent_keeps_the_empty_overlays(self) -> None:
        is_over = threading.Event()

        def respond(_: Request) -> Answer:
            # The parent responds neither to the fork nor to the question for its overlays.
            if len(self.requests) > 1:
                is_over.wait(10)
                return b""
            return 200, self.vm

        client = kiln.Client(self.kiln(respond).socket or "", timeout=0.5)
        child = kiln.Child(
            "a", self.path("a.s"), disks={"disk1": kiln.Overlay(path=self.path("a.o"))}
        )
        with mock.patch("kiln._forking._PATIENCE", 0.1), self.assertRaises(TimeoutError):
            client.fork("web", [child])
        is_over.set()
        # The parent may continue with the new overlay.
        self.assertEqual(self.names(), ["web.o.1", "web.o.2"])

    def test_a_fork_without_a_response_keeps_the_layers_of_the_parent(self) -> None:
        def respond(request: Request) -> Answer:
            if request.line.startswith("GET"):
                return 200, self.vm
            if request.line.startswith("POST"):
                # Another client forks the parent before the question for its overlays.
                layers = [self.path("web.o.1"), self.path("web.o.2")]
                disk = {"id": "disk0", "path": "/root", "overlay": self.path("web.o.9")}
                self.vm = vm_document([{**disk, "layers": layers}])
            return b""

        with self.assertRaises(kiln.ConnectionLostError):
            self.kiln(respond).fork("web", [kiln.Child("a", self.path("a.s"))])
        self.assertEqual(self.names(), ["web.o.1", "web.o.2"])

    def test_a_fork_without_a_response_leaves_the_new_vm_at_a_socket_alone(self) -> None:
        # The child does not exist after the fork, so another program can start a VM at its socket
        # before the cleanup.
        listeners: list[socket.socket] = []

        def respond(request: Request) -> Answer:
            if request.line.startswith("GET"):
                return 200, self.vm
            for name in ("a.s", "a.v"):
                Path(self.path(name)).unlink()
                listener = socket.socket(socket.AF_UNIX)
                self.addCleanup(listener.close)
                listener.bind(self.path(name))
                listener.listen()
                listener.settimeout(0.05)
                listeners.append(listener)
            return b""

        child = kiln.Child("a", self.path("a.s"), vsock=self.path("a.v"))
        with self.assertRaises(kiln.ConnectionLostError):
            self.kiln(respond).fork("web", [child])
        self.assertEqual(self.names(), ["a.s", "a.v", "web.o.1"])
        for listener in listeners:
            # A connection may exist, but it was closed without a request.
            with contextlib.suppress(TimeoutError):
                connection, _ = listener.accept()
                with connection:
                    connection.settimeout(10)
                    self.assertEqual(connection.recv(4096), b"")

    def test_a_failed_fork_leaves_no_files(self) -> None:
        child = kiln.Child("a", self.path("a.s"), vsock=self.path("a.v"))
        with self.assertRaises(kiln.ProblemError):
            self.forkable((404, NOT_FOUND)).fork("web", [child])
        self.assertEqual(self.names(), ["web.o.1"])
        with self.assertRaises(kiln.ConnectionLostError):
            self.forkable(b"").fork("web", [child])
        self.assertEqual(self.names(), ["web.o.1"])
        with self.assertRaises(FileExistsError):
            self.forkable(b"").fork("web", [child, kiln.Child("b", self.path("web.o.1"))])
        self.assertEqual(self.names(), ["web.o.1"])
