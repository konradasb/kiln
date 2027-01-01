"""Tests with a real Kiln and real guests.

They need KVM, and the files that ``cargo xtask test`` puts on a lab host. Elsewhere they are
skipped.
"""

import contextlib
import os
import platform
import re
import shutil
import signal
import socket
import subprocess
import tempfile
import threading
import time
import unittest
from collections.abc import Callable
from pathlib import Path

import kiln

LAB = os.environ.get("KILN_LAB_DIRECTORY")
PATIENCE = 60

IS_AARCH64 = platform.machine() == "aarch64"
KERNEL_FILE = "guest/Image-aarch64" if IS_AARCH64 else "guest/vmlinux-x86_64"
ROOT_DISK_FILE = f"guest/rootfs-{platform.machine()}.ext4"

START_AGENT = (
    "busybox mount -t devtmpfs none /dev; busybox mkdir /dev/pts; "
    "busybox mount -t devpts none /dev/pts; busybox mount -t proc none /proc; "
    "busybox mount -t tmpfs none /tmp; echo READY; exec kiln-agent"
)

START_SERVERS = (
    "busybox ip link set lo up; busybox nc -lk -s 127.0.0.1 -p 7001 -e busybox wc -c & "
    "busybox nc -lk -s 127.0.0.1 -p 7002 -e busybox cat & "
)

GREET = "busybox nc -lk -p 7000 -e busybox echo HELLO & "

ECHO = "while read line; do echo got $line; done"

# The certificates have the extensions of those in the guide to remote access.
CREATE_CERTIFICATES = r"""set -e
create_key() {
    openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 \
        -pkeyopt ec_param_enc:named_curve -nodes -subj "/CN=$1" -keyout $1.key -out $1.csr
}
authority() {
    create_key $1
    printf '%s\n' basicConstraints=critical,CA:TRUE keyUsage=critical,keyCertSign \
        subjectKeyIdentifier=hash >$1.ext
    openssl x509 -req -sha256 -in $1.csr -signkey $1.key -days 2 -extfile $1.ext -out $1.pem
}
sign() {
    name=$1 authority=$2 serial=$3
    shift 3
    create_key $name
    printf '%s\n' basicConstraints=critical,CA:FALSE keyUsage=critical,digitalSignature \
        authorityKeyIdentifier=keyid "$@" >$name.ext
    openssl x509 -req -sha256 -in $name.csr -CA $authority.pem -CAkey $authority.key \
        -set_serial $serial -days 2 -extfile $name.ext -out $name.pem
    openssl verify -x509_strict -CAfile $authority.pem $name.pem
}
authority authority
sign host authority 1 extendedKeyUsage=serverAuth subjectAltName=IP:127.0.0.1
sign client authority 2 extendedKeyUsage=clientAuth
"""


@unittest.skipUnless(LAB, "needs a lab host")
class LabTest(unittest.TestCase):
    """A test with a directory for its VMs."""

    def setUp(self) -> None:
        self.lab = Path(LAB or "")
        self.directory = Path(tempfile.mkdtemp(prefix="kiln-py"))
        self.addCleanup(shutil.rmtree, self.directory)

    def launch(self, name: str) -> kiln.Process:
        command = [str(self.lab / "programs/kiln")]
        with (self.directory / f"{name}.log").open("wb") as output:
            socket = self.directory / f"{name}.sock"
            process = kiln.launch(socket, command=command, timeout=PATIENCE, stdout=output)
        self.addCleanup(process.kill)
        return process

    def spec(self, name: str, script: str = START_AGENT) -> kiln.VmSpec:
        return kiln.VmSpec(
            name=name,
            boot=kiln.BootSpec(
                kernel=str(self.lab / KERNEL_FILE),
                extra_arguments=f'init=/bin/sh -- -c "{script}"',
            ),
            memory=kiln.MemorySpec(size="128MiB"),
            disks=[kiln.DiskSpec(path=str(self.lab / ROOT_DISK_FILE), read_only=True)],
            vsock=kiln.VsockSpec(socket=self.path(f"{name}.vsock")),
        )

    def path(self, name: str) -> str:
        return str(self.directory / name)

    def new_disk(self, name: str) -> kiln.DiskSpec:
        with (self.directory / name).open("wb") as file:
            file.truncate(16 << 20)
        return kiln.DiskSpec(path=self.path(name), overlay=self.path(f"{name}.overlay"))

    def agent(self, name: str) -> kiln.Agent:
        return kiln.Agent(self.path(f"{name}.vsock"), patience=PATIENCE / 2)

    def shell(self, name: str, script: str) -> str:
        """Runs a script in a guest, and returns what it printed."""
        command = ["sh", "-c", script]
        return self.agent(name).run(command, text=True, check=True, timeout=PATIENCE).stdout

    def expect_echo(self, client: kiln.Client, name: str) -> None:
        """Waits until a guest answers what is typed."""
        with client.console(name) as console:
            console.settimeout(0.05)
            output, deadline, next_input = b"", time.monotonic() + PATIENCE, 0.0
            while b"got hello\r\n" not in output:
                self.assertLess(time.monotonic(), deadline, output)
                # What comes before the guest has a driver is lost, and too much of it waits.
                if time.monotonic() > next_input:
                    console.sendall(b"hello\n")
                    next_input = time.monotonic() + 0.1
                with contextlib.suppress(TimeoutError):
                    output += console.recv(4096)

    def expose(self, name: str) -> "tuple[kiln.Client, subprocess.Popen[str]]":
        """Has `kiln expose` serve a VM over TCP, and returns a client and the process."""
        subprocess.run(
            ["sh", "-c", CREATE_CERTIFICATES], cwd=self.directory, check=True, capture_output=True
        )
        arguments = ["--socket", self.path(f"{name}.sock"), "--listen", "127.0.0.1:0"]
        arguments += ["--certificate", self.path("host.pem"), "--key", self.path("host.key")]
        arguments += ["--client-authority", self.path("authority.pem")]
        command = [str(self.lab / "programs/kiln"), "expose", *arguments]
        exposed = subprocess.Popen(command, stdout=subprocess.PIPE, text=True)
        self.addCleanup(exposed.__exit__, None, None, None)
        self.addCleanup(exposed.kill)
        assert exposed.stdout is not None
        credentials = kiln.Credentials(
            certificate=self.path("client.pem"),
            key=self.path("client.key"),
            host_authority=self.path("authority.pem"),
        )
        self.address = exposed.stdout.readline().strip()
        return kiln.Client.remote(self.address, credentials, timeout=PATIENCE), exposed

    def keep_until_the_end(self, child: kiln.ForkedChild) -> kiln.ForkedChild:
        """Ends a child with the test. Its process is no child of this one."""
        self.assertIsNone(child.error)

        def delete() -> None:
            child.client.delete(child.name)

        self.addCleanup(delete)
        return child


class VmTest(LabTest):
    def test_a_vm_lives_through_its_life(self) -> None:
        vmm = self.launch("web")
        self.assertIn("fork", vmm.version().features)
        with self.assertRaises(kiln.ProblemError) as raised:
            vmm.create(kiln.VmSpec(boot=kiln.BootSpec(kernel="vmlinux")))
        self.assertEqual(raised.exception.problem.status, 422)
        self.assertIsNotNone(raised.exception.problem.pointer)

        vm = vmm.create(self.spec("web", "exec busybox sleep 1000"))
        self.assertEqual((vm.state, vm.spec.disks[0].id), (kiln.VmState.CREATED, "disk0"))
        self.assertEqual(vm.process.id, vmm.process.pid)
        for act, state in (
            (vmm.start, kiln.VmState.RUNNING),
            (vmm.pause, kiln.VmState.PAUSED),
            (vmm.resume, kiln.VmState.RUNNING),
            (vmm.stop, kiln.VmState.STOPPED),
        ):
            self.assertEqual(act("web").state, state)
        self.assertEqual(vmm.wait("web").reason, kiln.StopReason.KILLED)
        with self.assertRaises(TimeoutError):
            list(vmm.events("web", timeout=0.05))

        # The events end with the VM, and so does its process.
        events = []
        for event in vmm.events("web"):
            events.append(str(event.type))
            if event.type == kiln.EventType.STOPPED:
                vmm.delete("web")
        self.assertEqual(events, ["created", "started", "paused", "resumed", "stopped"])
        self.assertEqual(vmm.process.wait(PATIENCE), 0)
        with self.assertRaises(kiln.NotConnectedError):
            vmm.vms()

    def test_the_console_reaches_the_guest(self) -> None:
        vmm = self.launch("web")
        vmm.run(self.spec("web", ECHO))
        self.expect_echo(vmm, "web")

    def test_a_debugger_stops_the_guest(self) -> None:
        vmm = self.launch("web")
        vmm.run(self.spec("web"))
        self.agent("web").wait_until_ready()
        with vmm.debugger("web") as debugger:
            debugger.settimeout(PATIENCE)
            with self.assertRaises(kiln.ProblemError) as raised:
                vmm.debugger("web")
            self.assertEqual(raised.exception.code, kiln.ErrorCode.DEBUGGER_ATTACHED)
            # The packet asks for the reason of the stop, which is a trap of the first vCPU.
            debugger.sendall(b"$?#3f")
            expected = b"+$T05thread:1;"
            self.assertEqual(debugger.recv(len(expected), socket.MSG_WAITALL), expected)
        # The guest continues without a debugger.
        self.shell("web", "true")

    def test_commands_run_in_the_guest(self) -> None:
        self.launch("web").run(self.spec("web"))
        agent = self.agent("web")
        agent.wait_until_ready()
        script = "cat; echo $COLOR; pwd; echo oops >&2; exit 4"
        done = agent.run(
            ["sh", "-c", script], input="input ", env={"COLOR": "blue"}, cwd="/tmp", text=True
        )
        self.assertEqual((done.returncode, done.stderr), (4, "oops\n"))
        self.assertEqual(done.stdout, "input blue\n/tmp\n")
        with self.assertRaises(FileNotFoundError):
            agent.run(["nothing"])
        with self.assertRaises(subprocess.TimeoutExpired):
            agent.run(["sleep", "1000"], timeout=0.2)
        with agent.start(["sleep", "1000"]) as command:
            command.send_signal(signal.SIGTERM)
            self.assertEqual(command.wait(PATIENCE), -signal.SIGTERM)

    def test_a_tree_goes_in_and_out(self) -> None:
        self.launch("web").run(self.spec("web"))
        site = self.directory / "site"
        (site / "a").mkdir(parents=True)
        large = b"0123456789abcdef" * 100_000
        (site / "a/large").write_bytes(large)
        (site / "a/large").chmod(0o640)
        (site / "link").symlink_to("a/large")
        self.agent("web").copy_in(site, "/tmp", timeout=PATIENCE)
        count = "busybox readlink /tmp/site/link; busybox wc -c < /tmp/site/link"
        self.assertEqual(self.shell("web", count), "a/large\n1600000\n")
        self.agent("web").write_file("/tmp/site/a/large", "new", mode=0o600, timeout=PATIENCE)
        self.assertEqual(self.shell("web", "cat /tmp/site/a/large"), "new")
        with self.assertRaises(kiln.AgentError):
            self.agent("web").write_file("/tmp/site", b"", timeout=PATIENCE)
        self.agent("web").write_file("/tmp/site/a/large", large, mode=0o640, timeout=PATIENCE)
        self.agent("web").copy_out("/tmp/site", self.directory / "copy", timeout=PATIENCE)
        self.assertEqual((self.directory / "copy/link").read_bytes(), large)
        self.assertEqual((self.directory / "copy/a/large").stat().st_mode & 0o777, 0o640)


class JailTest(LabTest):
    def test_a_vm_runs_in_a_jail(self) -> None:
        jail = kiln.Jail(root=self.directory / "jail", user=61_290)
        Path(jail.root).mkdir()
        # Kiln makes the socket of the guest there.
        os.chown(jail.root, jail.user, jail.user)
        spec = self.spec("web")
        self.assertIsNotNone(spec.boot.kernel)
        shutil.copy(str(spec.boot.kernel), jail.path("/kernel"))
        shutil.copy(spec.disks[0].path, jail.path("/disk"))
        spec.boot.kernel, spec.disks[0].path = "/kernel", "/disk"
        spec.vsock = kiln.VsockSpec(socket="/vsock.sock")
        command = [str(self.lab / "programs/kiln")]
        with kiln.launch_in_jail(
            jail, command=command, timeout=PATIENCE, stdout=subprocess.DEVNULL
        ) as vmm:
            vm = vmm.run(spec)
            self.assertEqual(vm.process.id, vmm.process.pid)
            status = Path(f"/proc/{vmm.process.pid}/status").read_text()
            self.assertIn("\nUid:\t61290\t61290\t", status)
            agent = kiln.Agent(jail.path("/vsock.sock"), patience=PATIENCE / 2)
            done = agent.run(["echo", "there"], text=True, timeout=PATIENCE)
            self.assertEqual(done.stdout, "there\n")


class SnapshotTest(LabTest):
    def test_the_agent_of_a_vm_on_another_host_is_reachable(self) -> None:
        self.launch("web")
        remote, _ = self.expose("web")
        remote.run(self.spec("web"))
        agent = remote.agent("web", patience=PATIENCE / 2)
        # More than the buffers of all sockets hold, in both directions at the same time.
        content = bytes(range(256)) * (16 << 10)
        self.assertTrue(agent.run(["cat"], input=content, timeout=PATIENCE).stdout == content)
        remote.delete("web")

    def test_a_server_in_the_guest_is_reachable(self) -> None:
        self.launch("web")
        remote, _ = self.expose("web")
        remote.run(self.spec("web", START_SERVERS + START_AGENT))
        content = bytes(range(256)) * (32 << 10)
        for agent in [self.agent("web"), remote.agent("web", patience=PATIENCE / 2)]:
            for port, expected in [(7001, b"%d\n" % len(content)), (7002, content)]:
                with agent.connect(port) as connection, connection.makefile("rb") as output:
                    connection.settimeout(PATIENCE)

                    def send(connection: kiln.GuestConnection = connection) -> None:
                        connection.sendall(content)
                        connection.shutdown(socket.SHUT_WR)

                    sender = threading.Thread(target=send)
                    sender.start()
                    self.assertTrue(output.read() == expected)
                    sender.join()

    def test_a_vm_on_another_host_is_saved_here(self) -> None:
        self.launch("web")
        remote, exposed = self.expose("web")
        spec = self.spec("web", ECHO)
        spec.memory.track_changes = True
        remote.run(spec)
        self.expect_echo(remote, "web")

        full = remote.snapshot("web", self.path("full"))
        later = remote.snapshot("web", self.path("later"), changes_since=full.id)
        self.assertEqual(later.parent, full.id)
        restored = self.launch("restored")
        vsock = kiln.VsockOverrides(socket=self.path("restored.vsock"))
        restored.restore(
            self.path("later"),
            parents=[self.path("full")],
            overrides=kiln.SpecOverrides(name="restored", vsock=vsock),
        )
        self.expect_echo(restored, "restored")

        remote.delete("web")
        self.assertEqual(exposed.wait(PATIENCE), 0)

    def test_a_vm_moves_to_another_host(self) -> None:
        source = self.launch("web")
        source.run(self.spec("web"))
        self.shell("web", "echo web > /tmp/name")
        destination = self.launch("moved")
        remote, _ = self.expose("moved")
        vsock = kiln.VsockOverrides(socket=self.path("moved.vsock"))
        stopped = source.migrate("web", remote, overrides=kiln.SpecOverrides(vsock=vsock))
        self.assertEqual(stopped.stop and stopped.stop.reason, kiln.StopReason.MIGRATED)
        self.assertEqual(self.shell("moved", "cat /tmp/name"), "web\n")
        source.delete("web")
        # The other way, the destination is a process on this host.
        back = self.launch("back")
        vsock = kiln.VsockOverrides(socket=self.path("back.vsock"))
        destination.migrate("web", back, overrides=kiln.SpecOverrides(vsock=vsock), max_pause=1)
        self.assertEqual(self.shell("back", "cat /tmp/name"), "web\n")

    def test_a_vm_goes_on_from_snapshots(self) -> None:
        first = self.launch("web")
        spec = self.spec("web")
        spec.memory.track_changes = True
        spec.disks.append(self.new_disk("data"))
        first.run(spec)
        self.shell("web", "echo one > /tmp/count; echo one > /dev/vdb; sync")
        full = first.snapshot("web", self.path("full"), with_disks=True)
        self.shell("web", "echo two > /tmp/count")
        first.snapshot("web", self.path("later"), changes_since=full.id, with_disks=True)

        for name, directory, parents in (("one", "full", []), ("two", "later", ["full"])):
            vmm = self.launch(name)
            overlay = kiln.DiskOverrides(overlay=self.path(f"{name}.overlay"))
            vm = vmm.restore(
                self.path(directory),
                parents=[self.path(parent) for parent in parents],
                load=kiln.MemoryLoad.EAGER if parents else kiln.MemoryLoad.LAZY,
                paused=bool(parents),
                overrides=kiln.SpecOverrides(
                    name=name,
                    vsock=kiln.VsockOverrides(socket=self.path(f"{name}.vsock")),
                    disks={"disk1": overlay},
                ),
            )
            if parents:
                self.assertEqual(vm.state, kiln.VmState.PAUSED)
                vmm.resume(name)
            read = "cat /tmp/count; busybox head -n 1 /dev/vdb"
            self.assertEqual(self.shell(name, read), f"{name}\none\n")
            if not parents:
                working_set = vmm.record_working_set(name, self.path("full"))
                self.assertEqual(working_set.snapshot, full.id)
                self.assertGreater(kiln.parse_size(working_set.read_size), 0)


class ForkTest(LabTest):
    def child(self, name: str) -> kiln.Child:
        return kiln.Child(name, self.path(f"{name}.sock"), vsock=self.path(f"{name}.vsock"))

    def test_a_fork_goes_on_from_the_same_moment(self) -> None:
        vmm = self.launch("web")
        spec = self.spec("web")
        spec.lifecycle.forkable = True
        temporary = self.new_disk("temporary")
        temporary.overlay, temporary.temporary_overlay = None, str(self.directory)
        spec.disks += [self.new_disk("data"), temporary]
        vmm.run(spec)
        read = "cat /tmp/name; busybox head -n 1 /dev/vdb; busybox head -n 1 /dev/vdc"
        write = "echo N > /tmp/name; echo N > /dev/vdb; echo N > /dev/vdc; sync"
        self.shell("web", write.replace("N", "web"))

        forks = vmm.fork("web", [self.child("a"), self.child("b")])
        first, _ = map(self.keep_until_the_end, forks.children)
        self.assertEqual(forks.vm.spec.disks[1].overlay, self.path("data.overlay.1"))
        self.shell("a", write.replace("N", "a"))
        for name, content in (("web", "web\n" * 3), ("a", "a\n" * 3), ("b", "web\n" * 3)):
            self.assertEqual(self.shell(name, read), content)

        # A child can have children, and nothing is in the way of their files.
        (grandchild,) = first.client.fork("a", [self.child("c")], paused=True).children
        self.keep_until_the_end(grandchild)
        vm = grandchild.client.resume("c")
        self.assertEqual(len(vm.spec.disks[1].layers), 2)
        self.assertEqual(self.shell("c", read), "a\n" * 3)

    def test_no_child_is_left_if_nobody_waits_for_it(self) -> None:
        vmm = self.launch("web")
        spec = self.spec("web")
        spec.lifecycle.forkable = True
        spec.disks.append(self.new_disk("data"))
        vmm.run(spec)
        self.agent("web").wait_until_ready()
        # The VM, and the server of its rings.
        at_start = len(self.processes())
        names = ["a.sock", "a.vsock", "b.sock", "b.vsock"]
        given_up = 0
        for milliseconds in range(1, 41):
            hurried = kiln.Client(vmm.socket, timeout=milliseconds / 1000)
            try:
                forks = hurried.fork("web", [self.child("a"), self.child("b")])
            except TimeoutError:
                given_up += 1
                self.assertEqual([name for name in names if Path(self.path(name)).exists()], [])
                continue
            for child in forks.children:
                child.client.timeout = PATIENCE
                child.client.delete(child.name)
            for name in names:
                Path(self.path(name)).unlink()
        self.assertGreater(given_up, 0)
        deadline = time.monotonic() + PATIENCE
        while len(self.processes()) > at_start:
            self.assertLess(time.monotonic(), deadline, self.processes())
            time.sleep(0.01)
        self.shell("web", "true")

    def processes(self) -> list[int]:
        """Returns the VMs of this test. A child has the arguments of its parent's process."""
        found = []
        for path in Path("/proc").glob("[0-9]*/cmdline"):
            try:
                if str(self.directory).encode() in path.read_bytes():
                    found.append(int(path.parent.name))
            except OSError:
                pass
        return found

    def test_a_fork_gets_a_tap_device(self) -> None:
        self.run_in_a_thread(self.fork_with_tap_devices)

    def test_a_fork_gets_a_new_network(self) -> None:
        self.run_in_a_thread(self.fork_with_new_networks)

    def run_in_a_thread(self, action: Callable[[], None]) -> None:
        failures: list[BaseException] = []

        def run() -> None:
            try:
                action()
            except BaseException as error:
                failures.append(error)

        # A thread, and what it starts, can have a host for themselves.
        thread = threading.Thread(target=run)
        thread.start()
        thread.join()
        for failure in failures:
            raise failure

    def fork_with_tap_devices(self) -> None:
        _leave_network_namespace()
        for number in (0, 1):
            for arguments in (
                f"tuntap add tap{number} mode tap vnet_hdr multi_queue",
                f"address add 10.9.{number}.1/24 dev tap{number}",
                f"link set tap{number} up",
            ):
                subprocess.run(["ip", *arguments.split()], check=True)
        vmm = self.launch("web")
        spec = self.spec("web")
        spec.lifecycle.forkable = True
        spec.networks.append(kiln.NetworkSpec(tap="tap0", queues=2))
        vmm.run(spec)
        ping = "busybox ping -c 1 -W 5 10.9.N.1"
        self.shell("web", "ip address add 10.9.0.2/24 dev eth0; ip link set eth0 up")
        self.assertIsNotNone(
            re.search("1 packets received", self.shell("web", ping.replace("N", "0")))
        )

        child = self.child("a")
        child.networks = {"net0": kiln.ChildNetwork(tap="nothing")}
        with self.assertRaisesRegex(OSError, "tap device nothing"):
            vmm.fork("web", [child])
        child.networks = {"net0": kiln.ChildNetwork(tap="tap0")}
        with self.assertRaisesRegex(OSError, "tap device tap0 is in use"):
            vmm.fork("web", [child])
        child.networks = {"net0": kiln.ChildNetwork(tap="tap1")}
        (forked,) = vmm.fork("web", [child]).children
        self.keep_until_the_end(forked)
        self.shell("a", "ip address add 10.9.1.2/24 dev eth0")
        self.shell("a", ping.replace("N", "1"))
        self.assertEqual(forked.client.vm("a").spec.networks[0].tap, "tap1")

    def fork_with_new_networks(self) -> None:
        _leave_network_namespace()
        vmm = self.launch("web")
        spec = self.spec("web", GREET + START_AGENT)
        spec.lifecycle.forkable = True
        spec.networks.append(kiln.NetworkSpec(backend=kiln.NetworkBackend.AUTOMATIC, queues=2))
        vms = [vmm.run(spec)]
        self.shell("web", "true")

        card = vms[0].spec.networks[0]
        networks = kiln.create_networks(card, 2, command=[str(self.lab / "programs/kiln")])
        children = [self.child("a"), self.child("b")]
        for child, network in zip(children, networks, strict=True):
            child.networks = {card.id or "": network}
        forks = vmm.fork("web", children)
        for network in networks:
            network.close()
        vms += [self.keep_until_the_end(child).client.vm(child.name) for child in forks.children]
        addresses = {vm.addresses[card.id or ""] for vm in vms}
        self.assertEqual(len(addresses), 3)
        for address in addresses:
            self.expect_greeting(address)

    def expect_greeting(self, address: str) -> None:
        """Waits until the server in a guest greets a client on the host."""
        deadline = time.monotonic() + PATIENCE
        greeting = b""
        while greeting != b"HELLO\n":
            self.assertLess(time.monotonic(), deadline, address)
            with (
                contextlib.suppress(OSError),
                socket.create_connection((address, 7000), timeout=1) as connection,
            ):
                greeting = connection.makefile("rb").read()


def _leave_network_namespace() -> None:
    # Python has os.unshare only since 3.12.
    import ctypes

    clone_newnet = 0x40000000
    if ctypes.CDLL(None, use_errno=True).unshare(clone_newnet) != 0:
        raise OSError(ctypes.get_errno(), "cannot leave the network namespace")
