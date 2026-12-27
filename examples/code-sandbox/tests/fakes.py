"""A guest agent without a guest, whose commands behave as the tests choose."""

import contextlib
from collections.abc import Callable, Iterator, Sequence
from io import BytesIO
from typing import Any, cast

import kiln

Behaviour = Callable[[BytesIO, BytesIO], int]
"""Writes to the standard output and the standard error, and returns the exit code or raises."""


class FakeCommand:
    def __init__(self, behaviour: Behaviour, stdout: BytesIO, stderr: BytesIO) -> None:
        self._behaviour = behaviour
        self._streams = (stdout, stderr)
        self.is_closed = False

    def __enter__(self) -> "FakeCommand":
        return self

    def __exit__(self, *_: object) -> None:
        self.is_closed = True

    def wait(self, timeout: float) -> int:
        return self._behaviour(*self._streams)


class FakeAgent:
    def __init__(self, behaviour: Behaviour) -> None:
        self._behaviour = behaviour
        self.code = b""
        self.commands: list[FakeCommand] = []
        self.max_output = 0

    def write_file(self, path: str, content: bytes, **_: Any) -> None:
        self.code = content

    def start(
        self,
        command: Sequence[str],
        *,
        stdout: BytesIO,
        stderr: BytesIO,
        max_output: int,
        **_: Any,
    ) -> FakeCommand:
        self.max_output = max_output
        self.commands.append(FakeCommand(self._behaviour, stdout, stderr))
        return self.commands[-1]


class FakeTemplate:
    """Counts its clones."""

    def __init__(self, behaviour: Behaviour) -> None:
        self.agent = FakeAgent(behaviour)
        self.created = 0
        self.removed = 0

    @contextlib.contextmanager
    def clone(self) -> Iterator[kiln.Agent]:
        self.created += 1
        try:
            yield cast(kiln.Agent, self.agent)
        finally:
            self.removed += 1
