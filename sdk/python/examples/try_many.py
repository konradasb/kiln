"""Forks a VM that runs, and has each child go on with a command of its own.

The VM needs ``lifecycle.forkable``, vsock and ``kiln-agent``. All children begin with the same
memory and disks, and none sees what another does::

    python try_many.py /run/web.sock web 'pytest -x' 'pytest --lf'
"""

import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import kiln


def main() -> None:
    """Forks the VM, and prints how each command ended."""
    socket, name, *commands = sys.argv[1:]
    with tempfile.TemporaryDirectory() as directory:
        children = [
            kiln.Child(
                name=f"{name}-try-{number}",
                socket=Path(directory) / f"{number}.sock",
                vsock=Path(directory) / f"{number}.vsock",
            )
            for number in range(len(commands))
        ]
        forks = kiln.Client(socket).fork(name, children)

        def attempt(number: int) -> int:
            if error := forks.children[number].error:
                raise error
            agent = kiln.Agent(children[number].vsock or "")
            return agent.run(["sh", "-c", commands[number]]).returncode

        try:
            with ThreadPoolExecutor() as pool:
                for command, code in zip(
                    commands, pool.map(attempt, range(len(commands))), strict=True
                ):
                    print(f"{command}: {'worked' if code == 0 else f'failed with {code}'}")
        finally:
            for child in forks.children:
                if child.error is None:
                    child.client.delete(child.name)


if __name__ == "__main__":
    main()
