"""Runs a program in a VM of its own, and prints what it said.

The guest of Kiln's quick start has what this needs, Python and ``kiln-agent``::

    python run_code.py guest/vmlinux guest/rootfs.ext4 'print(6 * 7)'
"""

import sys
import tempfile
from pathlib import Path

import kiln


def main() -> None:
    """Boots the VM, copies the program in, and runs it."""
    kernel, image, code = sys.argv[1:]
    with tempfile.TemporaryDirectory() as name:
        directory = Path(name)
        with kiln.launch(directory / "api.sock") as vmm:
            vsock = str(directory / "vsock.sock")
            disk = kiln.DiskSpec(path=str(Path(image).resolve()), temporary_overlay=name)
            vmm.run(
                kiln.VmSpec(
                    boot=kiln.BootSpec(kernel=str(Path(kernel).resolve())),
                    disks=[disk],
                    vsock=kiln.VsockSpec(socket=vsock),
                    serial=kiln.SerialSpec(output=kiln.SerialOutput.NONE),
                )
            )
            agent = kiln.Agent(vsock)
            agent.write_file("/tmp/program.py", code)
            done = agent.run(["python3", "/tmp/program.py"], timeout=60, text=True)
    print(done.stdout, end="")
    sys.exit(done.returncode)


if __name__ == "__main__":
    main()
