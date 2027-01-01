"""The event stream of a VM, over several connections if necessary.

The end of a connection is not the end of the VM. The process of the VM closes the streams of slow
clients, and a gateway can close any connection, for example after a time without events.
"""

import errno
import http.client
import time
from collections.abc import Callable, Iterator

from ._connection import Connection, Deadline
from ._documents import from_json
from ._models import ErrorCode, Event
from .errors import (
    AccessDeniedError,
    ConnectionLostError,
    InvalidResponseError,
    KilnError,
    NotConnectedError,
    ProblemError,
)

_MAX_EVENT_SIZE = 1 << 20

# The number of consecutive attempts to open the stream before its error is final.
_MAX_ATTEMPTS = 5

# The pause in seconds before the first attempt. Each further pause is twice as long.
_FIRST_PAUSE = 0.1

# The maximum pause between two attempts. After a stream that has lasted for this time, the next
# pause is the first one again.
_MAX_PAUSE = 5.0

_Opened = tuple[Connection, http.client.HTTPResponse]


class EventStream:
    """The events of a VM after one of them."""

    def __init__(
        self,
        connect: Callable[[int, Deadline], _Opened],
        after: int,
        limit: Deadline,
        timeout: float | None,
        *,
        is_remote: bool,
    ) -> None:
        """Prepares a stream.

        Args:
            connect: Requests the events after one of them, until the deadline.
            after: The ``id`` of the event before the first one.
            limit: The end of the whole stream.
            timeout: The time limit in seconds for a response.
            is_remote: Whether the VM is on another host.

        """
        self._connect = connect
        self._last = after
        self._limit = limit
        self._timeout = timeout
        self._is_remote = is_remote
        self._pause = _FIRST_PAUSE

    def __iter__(self) -> Iterator[Event]:
        opened: _Opened | None = self._open()
        while opened is not None:
            connection, response = opened
            start = time.monotonic()
            with connection:
                connection.deadline = self._limit
                yield from self._events_in(response)
            if time.monotonic() - start >= _MAX_PAUSE:
                self._pause = _FIRST_PAUSE
            opened = self._reopen()

    def _open(self) -> _Opened:
        """Opens the stream for the first time.

        The process of the VM refuses it while it has too many streams, which can change soon.
        """
        deadline = self._limit.at_most(self._timeout)
        attempt = 1
        while True:
            try:
                return self._connect(self._last, deadline)
            except ProblemError as error:
                if error.code != ErrorCode.HOST_EXHAUSTED or attempt == _MAX_ATTEMPTS:
                    raise
            attempt += 1
            self._wait(deadline)

    def _reopen(self) -> _Opened | None:
        """Opens the stream after the last event, or returns None if the VM no longer exists."""
        attempt = 1
        while True:
            self._wait(self._limit)
            try:
                return self._connect(self._last, self._limit.at_most(self._timeout))
            except AccessDeniedError:
                raise
            except (KilnError, TimeoutError) as error:
                # This raises an error after the end of the whole stream.
                self._limit.remaining()
                if self._is_gone(error):
                    return None
                if attempt == _MAX_ATTEMPTS:
                    if self._is_unreachable(error):
                        return None
                    raise
            attempt += 1

    def _wait(self, deadline: Deadline) -> None:
        """Waits for the time between two attempts."""
        deadline.sleep(self._pause)
        self._pause = min(2 * self._pause, _MAX_PAUSE)

    def _is_gone(self, error: Exception) -> bool:
        """Returns whether an error shows that the VM no longer exists, or has no process."""
        if isinstance(error, ProblemError):
            return error.code == ErrorCode.VM_NOT_FOUND
        if self._is_remote or not isinstance(error, NotConnectedError):
            return False
        # There is no cause if another process has replaced the socket.
        cause = error.__cause__
        return not isinstance(cause, OSError) or cause.errno in (errno.ENOENT, errno.ECONNREFUSED)

    def _is_unreachable(self, error: Exception) -> bool:
        """Returns whether a gateway has no connection to the VM, which may be gone."""
        is_refused = isinstance(error.__cause__, ConnectionRefusedError)
        return self._is_remote and (isinstance(error, ConnectionLostError) or is_refused)

    def _events_in(self, response: http.client.HTTPResponse) -> Iterator[Event]:
        """Returns the events of one connection, until it ends."""
        while True:
            try:
                line = response.readline(_MAX_EVENT_SIZE)
            except TimeoutError:
                raise
            except (OSError, http.client.HTTPException):
                return
            if len(line) == _MAX_EVENT_SIZE:
                raise InvalidResponseError("an event exceeds the maximum size")
            if not line.endswith(b"\n"):
                # The connection has ended, possibly within a line.
                return
            # The document also contains the number. All other lines are irrelevant.
            if line.startswith(b"data:"):
                event = from_json(Event, line.removeprefix(b"data:"))
                self._last = event.id
                yield event
