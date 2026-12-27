"""Runs the code of the guide in ``docs/sdk/README.md`` with a real guest."""

import os
from pathlib import Path
from unittest import mock

import guide
from test_vms import KERNEL_FILE, ROOT_DISK_FILE, START_AGENT, LabTest

import kiln


class GuideTest(LabTest):
    def test_the_guide_works(self) -> None:
        images, run = self.path("images"), str(self.directory)
        Path(images).mkdir()
        Path(images, "vmlinux").symlink_to(self.lab / KERNEL_FILE)
        Path(images, "rootfs.ext4").symlink_to(self.lab / ROOT_DISK_FILE)
        Path(run, "job.sh").write_text("echo done >/tmp/result\n")
        path = f"{self.lab / 'programs'}:{os.environ['PATH']}"
        with mock.patch.dict(os.environ, {"PATH": path}):
            self.follow_the_guide(images, run)

    def follow_the_guide(self, images: str, run: str) -> None:
        spec = guide.describe(images, run)
        spec.boot.extra_arguments = f'init=/bin/sh -- -c "{START_AGENT}"'
        vmm = guide.start(run, spec)
        self.addCleanup(vmm.kill)
        self.assertRegex(guide.run_commands(run, vmm), r"^6\.")
        self.assertEqual(Path(run, "result").read_text(), "done\n")

        copy = guide.save_and_restore(run, vmm)
        self.addCleanup(copy.kill)
        self.assertEqual(self.shell("copy", "cat /tmp/result"), "done\n")
        self.assertEqual(guide.fork(run, vmm), ["done\n"] * 3)
        self.assertIn("other", guide.handle_errors(vmm))

        self.launch("moved")
        _, exposed = self.expose("moved")
        destination = guide.migrate(run, run, self.address, vmm)
        self.assertEqual(destination.vm("web").state, kiln.VmState.RUNNING)
        destination.delete("web")
        self.assertEqual(exposed.wait(60), 0)
