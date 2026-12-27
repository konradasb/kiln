"""The execution of one program in a VM of its own."""

import io
import threading
from collections.abc import Callable
from contextlib import AbstractContextManager
from dataclasses import dataclass
from enum import StrEnum

import kiln

from .limits import Limits

_PROGRAM = "/tmp/program"
_COPY_SECONDS = 10

INTERPRETERS = {
    "python": ["python3", "-u"],
    "shell": ["sh"],
}
"""The command that runs a program, by language."""


class BusyError(Exception):
    """The maximum number of programs is running."""


@dataclass(frozen=True, kw_only=True)
class Program:
    """A program from a user."""

    language: str
    """A key of :data:`INTERPRETERS`."""

    code: str
    """The source code."""

    stdin: str = ""
    """The standard input."""


class Outcome(StrEnum):
    """The reason for the end of a program."""

    EXITED = "exited"
    """The program has ended by itself, or a signal in the guest has killed it."""

    TIME_LIMIT = "time-limit"
    """The program has exceeded the time limit."""

    OUTPUT_LIMIT = "output-limit"
    """The program has written too much output. The result contains the first part."""

    GUEST_FAILED = "guest-failed"
    """The program has made its guest unusable, for example with a shutdown."""


@dataclass(frozen=True, kw_only=True)
class Result:
    """What the guest reports about a program. All of it can be forged by the program."""

    outcome: Outcome
    """The reason for the end."""

    exit_code: int | None
    """The exit code, or the negative number of the signal that killed the program. It is None if
    the service ended the program."""

    stdout: str
    """The standard output."""

    stderr: str
    """The standard error."""


class Sandbox:
    """Runs a limited number of programs at the same time."""

    def __init__(
        self, clone: Callable[[], AbstractContextManager[kiln.Agent]], limits: Limits
    ) -> None:
        """Runs each program in another result of ``clone``, such as ``Template.clone``."""
        self._clone = clone
        self._limits = limits
        self._places = threading.BoundedSemaphore(limits.runs)

    def run(self, program: Program) -> Result:
        """Runs a program until it ends or exceeds a limit, and removes its VM."""
        if not self._places.acquire(blocking=False):
            raise BusyError
        try:
            with self._clone() as agent:
                return _run(agent, program, self._limits)
        finally:
            self._places.release()


def _run(agent: kiln.Agent, program: Program, limits: Limits) -> Result:
    agent.write_file(_PROGRAM, _encoded(program.code), timeout=_COPY_SECONDS)
    stdout, stderr = io.BytesIO(), io.BytesIO()
    exit_code = None
    # The end of this block kills the program, if it is still running.
    with agent.start(
        [*INTERPRETERS[program.language], _PROGRAM],
        stdin=io.BytesIO(_encoded(program.stdin)),
        stdout=stdout,
        stderr=stderr,
        cwd="/tmp",
        max_output=limits.output_bytes,
    ) as command:
        try:
            exit_code = command.wait(limits.seconds)
            outcome = Outcome.EXITED
        except TimeoutError:
            outcome = Outcome.TIME_LIMIT
        except kiln.OutputTooLargeError:
            outcome = Outcome.OUTPUT_LIMIT
        except kiln.KilnError:
            outcome = Outcome.GUEST_FAILED
    return Result(
        outcome=outcome,
        exit_code=exit_code,
        stdout=_text(stdout),
        stderr=_text(stderr),
    )


def _text(output: io.BytesIO) -> str:
    """Returns the output as text, in which each invalid byte is replaced."""
    return output.getvalue().decode(errors="replace")


def _encoded(text: str) -> bytes:
    """Returns the text in UTF-8, without the surrogates that a JSON string can contain."""
    return text.encode(errors="replace")
