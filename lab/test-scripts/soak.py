#!/usr/bin/env python3
"""Creates, forks, saves, restores, migrates and removes VMs in a loop, and checks for leaks.

Each round uses new VMs. One VM exists for the whole test, and is forked and saved in each round.
After each round, no process, network interface, firewall rule, mount or file of the round may
remain, and the process of the long-lived VM must have as many threads and open files as before.
Its memory without that of the guest is recorded, because only a trend shows a leak.

A round writes several snapshots. On a host with an SSD, DIRECTORY should be in memory, such as in
`/dev/shm`. A pause after each round leaves time for other programs.

The networks of the VMs belong to the network namespace of this script. `ip netns exec` starts it
in one of its own.

usage: soak.py KILN GUEST DIRECTORY HOURS

KILN is the program, GUEST a directory with `vmlinux` and `rootfs.ext4`, and DIRECTORY the new
directory for the files of the test. A line for each round is added to DIRECTORY/rounds.tsv. The
exit code is 1 after the first failure, and the files of the round are kept.
"""

import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import time
from pathlib import Path

AGENT = (
    "busybox mount -t devtmpfs none /dev; busybox mount -t proc none /proc; "
    "busybox mount -t sysfs none /sys; busybox mkdir -p /dev/shm; "
    "busybox mount -t tmpfs none /dev/shm; exec kiln-agent"
)
"""The first program of a guest: a shell that starts the agent."""

LONG_LIVED = "resident"
"""The name of the VM that exists for the whole test."""

WARM_UP_ROUNDS = 5
"""The rounds before the first count of threads and open files."""

PAUSE_S = 4
"""The pause after each round, in seconds."""

PAUSES = 50
"""The pauses of the long-lived VM in each round. A small leak for each request becomes visible only
after many requests."""

MAX_GROWTH_KIB = 4096
"""The maximum growth of the long-lived process: the median of the last rounds minus the first."""


UPTIME = "read -r uptime idle < /proc/uptime; echo $uptime"
"""Prints the uptime of a guest, whose image may have no `cut`."""


class SoakError(Exception):
    """A failed step or a leak."""


class Soak:
    """The files and commands of the test."""

    def __init__(self, kiln: Path, guest: Path, directory: Path) -> None:
        self.kiln = kiln
        self.guest = guest
        self.directory = directory
        self.runtime = directory / "runtime"
        self.runtime.mkdir(mode=0o700, parents=True)
        self.environment = os.environ | {
            "XDG_RUNTIME_DIR": str(self.runtime),
            "KILN_IMAGES": str(directory / "images"),
        }

    def run(self, *arguments: str, seconds: int = 60) -> str:
        """Runs a command of Kiln, and returns its output."""
        command = [str(self.kiln), *arguments]
        try:
            done = subprocess.run(
                command,
                env=self.environment,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=seconds,
            )
        except subprocess.TimeoutExpired as error:
            raise SoakError(f"no end after {seconds} s: {' '.join(arguments)}") from error
        if done.returncode != 0:
            raise SoakError(f"exit code {done.returncode}: {' '.join(arguments)}\n{done.stderr}")
        return done.stdout.strip()

    def in_guest(self, vm: str, script: str) -> str:
        """Runs a shell script in a guest, and returns its output."""
        return self.run("exec", "--no-input", vm, "--", "sh", "-c", script)

    def start(self, name: str, *options: str) -> None:
        """Starts a VM that can be forked, saved incrementally and migrated."""
        self.run(
            "run",
            "--detach",
            "--name",
            name,
            "--kernel",
            str(self.guest / "vmlinux"),
            "--memory",
            "256MiB",
            "--cpus",
            "2",
            "--extra-arguments",
            f'init=/bin/sh -- -c "{AGENT}"',
            "--vsock",
            "cid=3",
            "--net",
            "--set",
            "lifecycle.forkable=true",
            "--set",
            "memory.track_changes=true",
            *options,
        )

    def root_disk(self, options: str) -> str:
        """Returns the fields of the root disk."""
        return f"path={self.guest / 'rootfs.ext4'},{options}"


def expect(actual: str, expected: str, what: str) -> None:
    """Fails if a guest has other data than expected."""
    if actual != expected:
        raise SoakError(f"{what}: {actual!r} instead of {expected!r}")


def play_round(soak: Soak, number: int) -> None:
    """Takes new VMs through their whole life."""
    files = soak.directory / "round"
    files.mkdir()
    name = f"vm{number}"
    # The guest keeps one copy of the data in memory and one on its disk.
    data = secrets.token_hex(16)
    write = f"echo {data} > /dev/shm/data; echo {data} > /root/data; sync"
    read = "cat /dev/shm/data /root/data; sync; echo 3 > /proc/sys/vm/drop_caches; cat /root/data"
    expected = "\n".join([data] * 3)

    disk = soak.root_disk(f"temporary_overlay={files}")
    soak.start(name, "--disk", disk)
    soak.in_guest(name, write)

    children = soak.run("fork", "--count", "2", "--temporary-overlays", str(files), name).split()
    for vm in [name, *children]:
        expect(soak.in_guest(vm, read), expected, f"data after the fork in {vm}")
    soak.run("rm", "--force", children[0])

    # The remaining child is independent of its parent.
    soak.run("snapshot", "create", name, str(files / "full"))
    soak.in_guest(name, "echo later > /dev/shm/later")
    soak.run(
        "snapshot", "create", "--parent", str(files / "full"), name, str(files / "incremental")
    )
    soak.run("rm", "--force", name)
    expect(soak.in_guest(children[1], read), expected, "data after the end of the parent")
    soak.run("rm", "--force", children[1])

    for load in ["lazy", "eager"]:
        soak.run(
            "snapshot",
            "restore",
            "--load",
            load,
            "--parent",
            str(files / "full"),
            "--disk",
            f"disk0=temporary_overlay={files}",
            str(files / "incremental"),
        )
        expect(soak.in_guest(name, read), expected, f"data after the {load} restore")
        expect(soak.in_guest(name, "cat /dev/shm/later"), "later", "data of the increment")
        if load == "lazy":
            soak.run("rm", "--force", name)

    destination = f"{name}-moved"
    soak.run("serve", "--detach", "--name", destination)
    soak.run("migrate", name, destination)
    expect(soak.in_guest(destination, read), expected, "data after the migration")
    soak.run("stop", destination)
    soak.run("rm", "--force", destination)
    shutil.rmtree(files)


def use_long_lived(soak: Soak, number: int) -> None:
    """Forks, saves and pauses the long-lived VM, which must continue."""
    files = soak.directory / "resident-round"
    files.mkdir()
    before = float(soak.in_guest(LONG_LIVED, UPTIME))
    child = soak.run("fork", LONG_LIVED)
    soak.in_guest(child, f"echo {number} > /dev/shm/round")
    soak.run("snapshot", "create", child, str(files / "child"))
    soak.run("rm", "--force", child)
    soak.run("snapshot", "create", LONG_LIVED, str(files / "resident"))
    for _ in range(PAUSES):
        soak.run("pause", LONG_LIVED)
        soak.run("resume", LONG_LIVED)
    after = float(soak.in_guest(LONG_LIVED, UPTIME))
    if after <= before:
        raise SoakError(f"the uptime of the long-lived VM went from {before} to {after} s")
    soak.in_guest(LONG_LIVED, "test ! -e /dev/shm/round")
    shutil.rmtree(files)


def traces(soak: Soak) -> dict[str, list[str]]:
    """Returns everything on the host that belongs to the VMs of this test."""
    processes = []
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        try:
            environment = (entry / "environ").read_bytes().split(b"\0")
            state = (entry / "stat").read_text().rpartition(")")[2].split()[0]
            command = (entry / "comm").read_text().strip()
        except OSError:
            continue
        mark = f"XDG_RUNTIME_DIR={soak.runtime}".encode()
        # A thread that ends at this moment, or a process that nobody has waited for, is no leak.
        if mark in environment and state != "Z":
            processes.append(command)
    links = json.loads(subprocess.check_output(["ip", "-json", "link"]))
    rules = subprocess.check_output(["nft", "list", "ruleset"], text=True)
    mounts = Path("/proc/self/mounts").read_text().splitlines()
    return {
        "processes": sorted(processes),
        "network interfaces": sorted(link["ifname"] for link in links),
        # Counters and handles change with each packet.
        "firewall rules": sorted(re.sub(r"packets \d+ bytes \d+", "", rules).splitlines()),
        "mounts": sorted(line for line in mounts if str(soak.directory) in line),
        "files": sorted(str(path.relative_to(soak.runtime)) for path in soak.runtime.rglob("*")),
    }


def compare(before: dict[str, list[str]], after: dict[str, list[str]]) -> None:
    """Fails if a round has left something."""
    for kind, expected in before.items():
        if after[kind] != expected:
            added = [item for item in after[kind] if item not in expected]
            missing = [item for item in expected if item not in after[kind]]
            raise SoakError(
                f"{kind}: {len(expected)} before the round and {len(after[kind])} after it; "
                f"new {added}, missing {missing}"
            )


def process_of(soak: Soak, vm: str) -> Path:
    """Returns the directory in `/proc` of the process of a VM."""
    rows = [line.split() for line in soak.run("ps").splitlines()]
    (process,) = [row[-1] for row in rows if row[0] == vm]
    return Path("/proc") / process


def sizes_of(process: Path) -> tuple[int, int, int]:
    """Returns the threads, the open files and the private memory in KiB of a process.

    The memory does not include that of the guest.
    """
    own = 0
    is_of_guest = False
    for line in (process / "smaps").read_text().splitlines():
        addresses = re.match(r"([0-9a-f]+)-([0-9a-f]+) ", line)
        if addresses:
            start, end = (int(address, 16) for address in addresses.groups())
            # Guest memory is the only mapping of this size, and a fork can divide it.
            is_of_guest = end - start >= 2 << 20 and start % (2 << 20) == 0
        elif line.startswith(("Anonymous:", "Swap:")) and not is_of_guest:
            own += int(line.split()[1])
    threads = len(list((process / "task").iterdir()))
    files = len(list((process / "fd").iterdir()))
    return threads, files, own


def median(values: list[int]) -> int:
    """Returns the median."""
    return sorted(values)[len(values) // 2]


def main() -> int:
    """Runs the test."""
    if len(sys.argv) != 5:
        print(__doc__, file=sys.stderr)
        return 2
    kiln, guest, directory = (Path(argument).resolve() for argument in sys.argv[1:4])
    deadline = time.monotonic() + float(sys.argv[4]) * 3600
    soak = Soak(kiln, guest, directory)
    soak.start(LONG_LIVED, "--disk", soak.root_disk("read_only=true"))
    soak.in_guest(LONG_LIVED, "true")
    process = process_of(soak, LONG_LIVED)
    expected = traces(soak)
    counts = None
    memory: list[int] = []
    number = 0
    failure = None
    with (directory / "rounds.tsv").open("a", buffering=1) as rounds:
        rounds.write("round\tseconds\tthreads\tfiles\tmemory_kib\n")
        while time.monotonic() < deadline and failure is None:
            number += 1
            started = time.monotonic()
            try:
                play_round(soak, number)
                use_long_lived(soak, number)
                compare(expected, traces(soak))
                threads, files, own = sizes_of(process)
                if number == WARM_UP_ROUNDS:
                    counts = (threads, files)
                elif counts is not None and (threads, files) != counts:
                    raise SoakError(f"threads and files: {(threads, files)} instead of {counts}")
                if number >= WARM_UP_ROUNDS:
                    memory.append(own)
                    growth = median(memory[-50:]) - median(memory[:50])
                    if growth > MAX_GROWTH_KIB:
                        raise SoakError(f"the long-lived process has grown by {growth} KiB")
                seconds = time.monotonic() - started
                rounds.write(f"{number}\t{seconds:.1f}\t{threads}\t{files}\t{own}\n")
                time.sleep(PAUSE_S)
            except SoakError as error:
                failure = error
    if failure is not None:
        print(f"round {number} failed: {failure}", file=sys.stderr)
        return 1
    soak.run("rm", "--force", LONG_LIVED)
    growth = median(memory[-50:]) - median(memory[:50]) if memory else 0
    print(f"{number} rounds without a leak; the long-lived process has grown by {growth} KiB")
    return 0


if __name__ == "__main__":
    sys.exit(main())
