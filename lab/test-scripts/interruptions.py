#!/usr/bin/env python3
"""Kills commands and VM processes at random moments, and checks for damage and leaks.

Each round starts a VM, begins an operation on it, and kills either the command or a process of a
VM with SIGKILL after a random time. Then it checks:

- If only the command was killed, the guest still runs and has its data. After a migration, exactly
  one process has the guest.
- `kiln ps` works, `kiln rm --force` removes every VM that it lists, and `kiln rm --stopped` the
  remaining directories.
- No process, network interface, firewall rule, mount or runtime file remains.

The requirements are the same as for `soak.py`, whose functions this script uses.

usage: interruptions.py KILN GUEST DIRECTORY HOURS [SEED]

A line for each round is added to DIRECTORY/rounds.tsv. The exit code is 1 after the first failure,
and the files of the round are kept. The same SEED selects the same operations and moments.
"""

import os
import random
import shutil
import signal
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

from soak import Soak, SoakError, compare, expect, process_of, traces

DATA = "a value of the guest"
"""The data that each guest keeps in memory and on its disk."""

CLEANUP_S = 20
"""The maximum time until the last trace of a removed VM has gone, in seconds."""


@dataclass
class Operation:
    """An operation that can be interrupted."""

    arguments: list[str]
    """The arguments of the command."""
    targets: list[str]
    """What is killed: `command`, or the name of a VM."""
    keeps_guest: bool = True
    """Whether the guest must survive the end of the command."""


def operations(name: str, files: Path) -> dict[str, Operation]:
    """Returns the operations by name."""
    overlay = f"disk0=temporary_overlay={files}"
    saved = str(files / "saved")
    return {
        "snapshot": Operation(
            ["snapshot", "create", name, str(files / "new")], ["command", name]
        ),
        "fork": Operation(
            ["fork", "--count", "2", "--temporary-overlays", str(files), name], ["command", name]
        ),
        "migrate": Operation(["migrate", name, "moved"], ["command", name, "moved"]),
        "restore": Operation(
            ["snapshot", "restore", "--name", "restored", "--disk", overlay, saved], ["command"]
        ),
        "add": Operation(
            ["device", "add", name, "--disk", str(files / "data.img")], ["command", name]
        ),
        "network": Operation(["device", "add", name, "--net"], ["command", name]),
        "resize": Operation(["resize", "--cpus", "4", name], ["command", name]),
        "remove": Operation(["rm", "--force", name], ["command"], keeps_guest=False),
        "pause": Operation(["pause", name], ["command"], keeps_guest=False),
    }


def listed(soak: Soak) -> dict[str, str]:
    """Returns the state of each VM, and of each process without one."""
    rows = [line.split() for line in soak.run("ps").splitlines()[1:]]
    return {row[0]: line_state(row) for row in rows}


def line_state(row: list[str]) -> str:
    """Returns the state in a row of `kiln ps`."""
    states = {"running", "paused", "stopped", "failed", "waiting", "created"}
    return next((field for field in row[1:] if field in states), "unknown")


def read_data(soak: Soak, vm: str) -> str:
    """Returns the data of a guest."""
    return soak.in_guest(vm, "cat /dev/shm/data /root/data")


def interrupt(soak: Soak, operation: Operation, target: str, delay: float) -> bool:
    """Starts an operation and kills the target. Returns whether the command was still running."""
    process = process_of(soak, target) if target != "command" else None
    command = subprocess.Popen(
        [str(soak.kiln), *operation.arguments],
        env=soak.environment,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    time.sleep(delay)
    was_running = command.poll() is None
    if process is None:
        command.kill()
    else:
        try:
            os.kill(int(process.name), signal.SIGKILL)
        except ProcessLookupError:
            pass
    try:
        command.wait(60)
    except subprocess.TimeoutExpired as error:
        command.kill()
        raise SoakError("the command does not end after the end of the VM process") from error
    return was_running


def check_guest(soak: Soak, name: str, kind: str) -> None:
    """Checks that the guest survived the end of a command."""
    expected = f"{DATA}\n{DATA}"
    if kind != "migrate":
        expect(read_data(soak, name), expected, f"data after a killed command ({kind})")
        return
    # The processes complete or cancel a migration by themselves.
    deadline = time.monotonic() + CLEANUP_S
    while True:
        states = listed(soak)
        places = [vm for vm in (name, "moved") if states.get(vm) == "running"]
        if len(places) == 1 or time.monotonic() > deadline:
            break
        time.sleep(0.2)
    if len(places) != 1:
        raise SoakError(f"the guest runs in {places} after a killed migration: {states}")
    expect(read_data(soak, places[0]), expected, "data after a killed migration")


def remove_all(soak: Soak, before: dict[str, list[str]]) -> None:
    """Removes all VMs, and waits until nothing of them remains."""
    for vm in listed(soak):
        soak.run("rm", "--force", vm)
    deadline = time.monotonic() + CLEANUP_S
    while True:
        # `kiln ps` does not list the directory of a killed command that was creating a VM. It is
        # removed here once it has the minimum age.
        soak.run("rm", "--stopped")
        try:
            return compare(before, traces(soak))
        except SoakError:
            if time.monotonic() > deadline:
                raise
        time.sleep(0.2)


def play_round(soak: Soak, number: int, random_source: random.Random) -> str:
    """Interrupts one operation, and returns its description."""
    before = traces(soak)
    files = soak.directory / "round"
    files.mkdir()
    name = f"vm{number}"
    disk = soak.root_disk(f"temporary_overlay={files}")
    options = ["--set", "lifecycle.hotplug=true", "--set", "cpu.max=4"]
    soak.start(name, "--disk", disk, *options)
    soak.in_guest(name, f"echo '{DATA}' > /dev/shm/data; echo '{DATA}' > /root/data; sync")
    possible = operations(name, files)
    kind = random_source.choice(list(possible))
    operation = possible[kind]
    target = random_source.choice(operation.targets)
    if kind == "migrate":
        soak.run("serve", "--detach", "--name", "moved")
    elif kind == "restore":
        soak.run("snapshot", "create", name, str(files / "saved"))
    elif kind == "add":
        with (files / "data.img").open("wb") as image:
            image.truncate(16 << 20)
    # Most operations take less than 300 ms, and their interesting moments are at the start.
    delay = random_source.uniform(0, 0.3) * random_source.random()
    description = f"{kind}\t{target if target in ('command', 'moved') else 'vm'}\t{delay:.4f}"
    was_running = interrupt(soak, operation, target, delay)
    if target == "command" and operation.keeps_guest:
        check_guest(soak, name, kind)
    remove_all(soak, before)
    shutil.rmtree(files)
    return f"{description}\t{was_running}"


def main() -> int:
    """Runs the test."""
    if len(sys.argv) not in (5, 6):
        print(__doc__, file=sys.stderr)
        return 2
    kiln, guest, directory = (Path(argument).resolve() for argument in sys.argv[1:4])
    deadline = time.monotonic() + float(sys.argv[4]) * 3600
    seed = int(sys.argv[5]) if len(sys.argv) == 6 else random.SystemRandom().randrange(1 << 32)
    print(f"seed {seed}", flush=True)
    soak = Soak(kiln, guest, directory)
    # The first VM of a user creates directories that remain.
    soak.start("first", "--disk", soak.root_disk("read_only=true"))
    soak.run("rm", "--force", "first")
    number = 0
    with (directory / "rounds.tsv").open("a", buffering=1) as rounds:
        rounds.write("round\toperation\tkilled\tdelay\twas_running\n")
        while time.monotonic() < deadline:
            number += 1
            # Each round has a source of its own, so that one round can be repeated.
            random_source = random.Random(f"{seed}-{number}")
            try:
                rounds.write(f"{number}\t{play_round(soak, number, random_source)}\n")
            except SoakError as error:
                print(f"round {number} failed: {error}", file=sys.stderr)
                return 1
    print(f"{number} rounds without damage or a leak")
    return 0


if __name__ == "__main__":
    sys.exit(main())
