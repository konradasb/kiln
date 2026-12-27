"""A test of the service with real guests.

It needs root, KVM, and the files that ``cargo xtask test`` puts on a lab host. Their guest has no
Python, so the programs are shell scripts.
"""

import json
import os
import platform
import threading
import time
import unittest
import urllib.request
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

from code_sandbox.limits import Limits
from code_sandbox.sandbox import Sandbox
from code_sandbox.service import Service
from code_sandbox.template import started_template
from code_sandbox.vm_process import Guest

LAB = Path(os.environ.get("KILN_LAB_DIRECTORY", ""))
KERNEL = "Image-aarch64" if platform.machine() == "aarch64" else "vmlinux-x86_64"
JAIL_USER = 61_291

# The init process of this guest does not start the agent.
START_AGENT = (
    "busybox mount -t devtmpfs none /dev; busybox mount -t proc none /proc; "
    "busybox mount -t sysfs none /sys; busybox mount -t tmpfs none /tmp; exec kiln-agent"
)
GUEST = Guest(
    kernel=LAB / "guest" / KERNEL,
    image=LAB / f"guest/rootfs-{platform.machine()}.ext4",
    kernel_arguments=f'rw init=/bin/sh -- -c "{START_AGENT}"',
    warm_up="echo warm >/root/state",
)
LIMITS = Limits(memory_mib=128, seconds=5, output_bytes=1000, runs=4)

Run = Callable[..., dict[str, Any]]


def vm_processes() -> list[str]:
    """Returns the process IDs of all VMs that this program has started."""
    # A process has the directory of the service in its arguments, or is in the control group of the
    # jail.
    found = []
    for directory in Path("/proc").glob("[0-9]*"):
        try:
            command = (directory / "cmdline").read_text()
            control_group = (directory / "cgroup").read_text()
        except OSError:
            continue
        if "/code-sandbox-" in command + control_group:
            found.append(directory.name)
    return found


@unittest.skipUnless(LAB.name, "needs a lab host")
class CodeSandboxTest(unittest.TestCase):
    def test_programs_run_in_clones(self) -> None:
        self.check_service(jail_user=None)

    def test_programs_run_in_jailed_clones(self) -> None:
        self.check_service(jail_user=JAIL_USER)

    def check_service(self, jail_user: int | None) -> None:
        command = [str(LAB / "programs/kiln")]
        with (
            started_template(GUEST, LIMITS, jail_user=jail_user, command=command) as template,
            Service(("127.0.0.1", 0), Sandbox(template.clone, LIMITS)) as service,
        ):
            thread = threading.Thread(target=service.serve_forever)
            thread.start()
            address = f"http://127.0.0.1:{service.server_address[1]}/runs"

            def run(code: str, **more: str) -> dict[str, Any]:
                document = json.dumps({"language": "shell", "code": code, **more})
                request = urllib.request.Request(
                    address, document.encode(), {"Content-Type": "application/json"}
                )
                with urllib.request.urlopen(request, timeout=30) as response:
                    result = json.load(response)
                assert isinstance(result, dict)
                return result

            try:
                self.assertNotEqual(vm_processes(), [])
                self.check_programs(run)
                self.check_limits(run)
            finally:
                service.shutdown()
                thread.join()
        deadline = time.monotonic() + 10
        while vm_processes() and time.monotonic() < deadline:
            time.sleep(0.01)
        self.assertEqual(vm_processes(), [])

    def check_programs(self, run: Run) -> None:
        result = run("read name; echo hello $name; echo no >&2; exit 3", stdin="guest\n")
        expected = {
            "outcome": "exited",
            "exit_code": 3,
            "stdout": "hello guest\n",
            "stderr": "no\n",
        }
        self.assertEqual(result, expected)

        # More forks than a disk can have layers, and as many at the same time as possible. Each
        # sees the files of the template, and none those of another program.
        program = "cat /root/state; ls /root; echo changed >>/root/state; touch /root/new"
        with ThreadPoolExecutor(LIMITS.runs) as pool:
            for result in pool.map(run, [program] * 24):
                self.assertEqual(result["stdout"], "warm\nstate\n", result)

        # Only the loopback interface exists.
        self.assertEqual(run("ls /sys/class/net")["stdout"], "lo\n")
        clock = int(run("date +%s")["stdout"])
        self.assertAlmostEqual(clock, time.time(), delta=5)

    def check_limits(self, run: Run) -> None:
        result = run("echo begun; sleep 60")
        self.assertEqual((result["outcome"], result["stdout"]), ("time-limit", "begun\n"))
        result = run("while true; do echo endless; done")
        self.assertEqual((result["outcome"], len(result["stdout"])), ("output-limit", 1000))
        # `tail` has to store a line without end.
        result = run("tail -n 1 /dev/zero")
        self.assertNotEqual((result["outcome"], result["exit_code"]), ("exited", 0))
        result = run("echo o >/proc/sysrq-trigger; sleep 60")
        self.assertEqual(result["outcome"], "guest-failed")
        self.assertEqual(run("echo fine")["stdout"], "fine\n")
