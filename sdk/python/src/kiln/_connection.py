"""Connections to Kiln and to guests, with a deadline for the whole operation."""

import contextlib
import errno
import http
import http.client
import io
import re
import socket
import ssl
import sys
import time
from collections.abc import Iterator, Mapping, Sequence
from typing import TypeVar

from ._created_socket import CreatedSocket
from ._documents import from_json
from ._models import Problem
from ._remote import RemoteHost
from ._socket_owner import SocketOwner
from .errors import (
    AccessDeniedError,
    ConnectionLostError,
    InvalidResponseError,
    KilnError,
    NotConnectedError,
    ProblemError,
)

T = TypeVar("T")

MAX_RESPONSE_SIZE = 16 << 20
"""The maximum size of a response. A guest may have compromised the process that sends it."""

MAX_PASSED_FILES = 253
"""The maximum number of open files in a request."""

_PIECE_SIZE = 64 << 10
"""The maximum number of bytes that are read from a response at once."""

_BUSY_INTERVAL = 0.001

_OUTCOME_TIMEOUT = 15.0
"""The time limit for the outcome of a cancelled operation, in seconds. Kiln itself waits for the
destination of a migration for no more than ten seconds."""

_MAX_CHUNK_LINE_SIZE = 4 << 10
_CHUNK_LINE = re.compile(rb"([0-9A-Fa-f]+)[ \t]*(?:;.*)?\r?\n")
"""The size of a chunk, and extensions, which have no meaning here."""

_ENDED_BY_PEER = (errno.EPIPE, errno.ECONNRESET, errno.ENOTCONN)
"""The errors of a write to a connection that the peer has closed. macOS has all three."""


def check_file_count(count: int) -> None:
    """Fails if a request has no room for this number of files.

    The number can come from the process of a VM, so it is checked before the files are created.
    """
    if count > MAX_PASSED_FILES:
        raise ValueError(f"the request has {count} files, but the maximum is {MAX_PASSED_FILES}")


class Deadline:
    """The end of an optional time limit."""

    def __init__(self, timeout: float | None) -> None:
        self._end = None if timeout is None else time.monotonic() + timeout

    def remaining(self) -> float | None:
        """Returns the remaining seconds. Raises TimeoutError if there are none."""
        if self._end is None:
            return None
        remaining = self._end - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("the time limit was exceeded")
        return remaining

    def at_most(self, timeout: float | None) -> "Deadline":
        """Returns the earlier of this end and that of another time limit, which starts now."""
        limited = Deadline(timeout)
        if limited._end is None or (self._end is not None and self._end < limited._end):
            limited._end = self._end
        return limited

    def of_first_attempt(self, count: int) -> "Deadline":
        """Returns the end of the first of several attempts, with equal shares of the time."""
        remaining = self.remaining()
        return Deadline(None if remaining is None else remaining / count)

    def sleep(self, seconds: float) -> None:
        """Sleeps, but at most for the remaining time."""
        remaining = self.remaining()
        time.sleep(seconds if remaining is None else min(seconds, remaining))


@contextlib.contextmanager
def _lost_hosts_reported() -> Iterator[None]:
    """Distinguishes a host that has disappeared from the end of the time limit.

    Python raises a TimeoutError for both.
    """
    try:
        yield
    except TimeoutError as error:
        if error.errno != errno.ETIMEDOUT:
            raise
        raise ConnectionAbortedError(error.errno, error.strerror) from error


def is_ended_by_peer(error: OSError) -> bool:
    """Returns whether a write failed because the peer has closed the connection.

    The last data of the peer can then still be received.
    """
    return error.errno in _ENDED_BY_PEER or isinstance(error, ssl.SSLEOFError)


class Connection:
    """A connection to a Unix socket, or to another host."""

    socket: socket.socket

    def __init__(
        self,
        target: str | CreatedSocket | RemoteHost,
        deadline: Deadline,
        headers: Mapping[str, str] | None = None,
    ) -> None:
        self.deadline = deadline
        self._base_path = ""
        self._headers = {"Host": "kiln", **(headers or {})}
        if isinstance(target, RemoteHost):
            self._base_path = target.base_path
            self._headers |= target.headers
            self.socket = target.connect(deadline)
        elif isinstance(target, CreatedSocket):
            self.socket = _connect(target.path, deadline)
            # The connection leads to the created socket if that is still at its path.
            if not target.is_present():
                self.socket.close()
                raise NotConnectedError(f"another process has replaced {target.path}")
        else:
            self.socket = _connect(target, deadline)

    def __enter__(self) -> "Connection":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def close(self) -> None:
        """Closes the connection, and wakes a thread that waits for the peer."""
        # Closing the socket alone does not wake the thread.
        with contextlib.suppress(OSError):
            self.socket.shutdown(socket.SHUT_RDWR)
        self.socket.close()

    def send(self, content: bytes, files: Sequence[int] = ()) -> None:
        """Sends all bytes, and the open files with the first of them."""
        view = memoryview(content)
        while view:
            self.socket.settimeout(self.deadline.remaining())
            with _lost_hosts_reported():
                if files:
                    sent = socket.send_fds(self.socket, [view], files)
                    files = ()
                else:
                    sent = self.socket.send(view)
            view = view[sent:]

    def send_request(self, content: bytes, files: Sequence[int] = ()) -> None:
        """Sends a request, which the peer may answer before it has read all of it.

        A peer that refuses a request closes the connection after the answer, so the rest of the
        request cannot be sent. If there is no answer, receiving it fails.
        """
        try:
            self.send(content, files)
        except OSError as error:
            if not is_ended_by_peer(error):
                raise

    def receive(self, size: int) -> bytes:
        """Receives some bytes, or none after the peer has closed the connection."""
        self.socket.settimeout(self.deadline.remaining())
        with _lost_hosts_reported():
            return self.socket.recv(size)

    def receive_exactly(self, size: int) -> bytes:
        """Receives this many bytes."""
        content = bytearray()
        while len(content) < size:
            more = self.receive(size - len(content))
            if not more:
                raise ConnectionLostError("the connection ended early")
            content += more
        return bytes(content)

    def makefile(self, _mode: str) -> io.BufferedReader:
        """Returns a file object for reading, as :mod:`http.client` requires."""
        return io.BufferedReader(_Reader(self), self._read_ahead)

    _read_ahead = io.DEFAULT_BUFFER_SIZE

    def request(
        self, method: str, path: str, headers: dict[str, str], body: bytes, files: Sequence[int]
    ) -> http.client.HTTPResponse:
        """Sends a request, and returns the response. An error response raises an exception."""
        check_file_count(len(files))
        headers = {
            **self._headers,
            "Content-Type": "application/json",
            "Content-Length": str(len(body)),
            "Connection": "close",
            **headers,
        }
        start = f"{method} {self._base_path}{path} HTTP/1.1"
        lines = [start, *(f"{name}: {headers[name]}" for name in headers)]
        if "Upgrade" in headers:
            # The bytes after the response belong to the caller.
            self._read_ahead = 1
        try:
            self.send_request("\r\n".join([*lines, "", ""]).encode() + body, files)
            # HTTPResponse uses only the method makefile of a socket.
            response = _Response(self, method=method)  # type: ignore[arg-type]
            response.begin()
        except TimeoutError:
            raise
        except http.client.RemoteDisconnected as error:
            raise ConnectionLostError("the connection ended early") from error
        except http.client.HTTPException as error:
            raise InvalidResponseError(f"invalid response: {error!r}") from error
        except OSError as error:
            raise ConnectionLostError(f"the connection ended early: {error}") from error
        if response.status >= 300:
            raise _error_in(response)
        return response


class ConnectionToOutcome(Connection):
    """A connection for a request that can be too late to cancel, such as a migration.

    At the end of the time limit, it ends its sending direction. Kiln then cancels the operation if
    possible, and otherwise completes it. It responds in both cases, except for Kiln 1.0.
    """

    is_cancelled = False

    def receive(self, size: int) -> bytes:
        try:
            return super().receive(size)
        except TimeoutError:
            if self.is_cancelled:
                raise
        self.is_cancelled = True
        self.deadline = Deadline(_OUTCOME_TIMEOUT)
        with contextlib.suppress(OSError):
            self.socket.shutdown(socket.SHUT_WR)
        return super().receive(size)


class _Response(http.client.HTTPResponse):
    """A response of a peer that is not trusted."""

    def _read_next_chunk_size(self) -> int:
        # The superclass accepts every number that int() accepts. With -1, it reads without a limit.
        # With text, readline() returns nothing, as at the end of the response.
        line = self.fp.readline(_MAX_CHUNK_LINE_SIZE)
        if not line.endswith(b"\n") and len(line) < _MAX_CHUNK_LINE_SIZE:
            self._close_conn()  # type: ignore[attr-defined]
            # The superclass reports this as an incomplete response.
            raise ValueError("the connection ended early")
        match = _CHUNK_LINE.fullmatch(line)
        size = int(match[1], 16) if match else -1
        if not 0 <= size <= sys.maxsize:
            raise InvalidResponseError("a chunk of the response has an invalid size")
        return size


def _error_in(response: http.client.HTTPResponse) -> KilnError:
    """Returns the error in the response to a request that failed."""
    if response.status == http.HTTPStatus.UNAUTHORIZED:
        # Only a gateway sends this status. Its text is not in the error, because it could repeat
        # the access token.
        return AccessDeniedError(
            "the server refused the access token or the certificate of this client"
        )
    body = read_body(response)
    try:
        return ProblemError(from_json(Problem, body))
    except InvalidResponseError:
        # A gateway that cannot reach the VM may send a page for a browser.
        return InvalidResponseError(f"HTTP status {response.status} without a Kiln error")


def read_document(response: http.client.HTTPResponse, kind: type[T]) -> T:
    """Reads the document in a response."""
    return from_json(kind, read_body(response))


def read_body(response: http.client.HTTPResponse) -> bytes:
    """Reads the body of a response."""
    body = bytearray()
    try:
        # read() would keep a list of all chunks. Many small ones need far more memory than their
        # content.
        while len(body) <= MAX_RESPONSE_SIZE and (piece := response.read1(_PIECE_SIZE)):
            body += piece
    except TimeoutError:
        raise
    except (OSError, http.client.HTTPException) as error:
        raise ConnectionLostError(f"the connection ended early: {error}") from error
    if len(body) > MAX_RESPONSE_SIZE:
        raise InvalidResponseError(f"the size of the response exceeds {MAX_RESPONSE_SIZE} bytes")
    if response.length:
        raise ConnectionLostError("the connection ended early")
    return bytes(body)


class _Reader(io.RawIOBase):
    """Reads from a connection, without closing it at the end."""

    def __init__(self, connection: Connection) -> None:
        self._connection = connection

    def readable(self) -> bool:
        return True

    def readinto(self, buffer: "memoryview") -> int:  # type: ignore[override]
        content = self._connection.receive(len(buffer))
        buffer[: len(content)] = content
        return len(content)


def _connect(path: str, deadline: Deadline) -> socket.socket:
    """Connects to a Unix socket, if its process has the user of the socket."""
    try:
        owner = SocketOwner.of(path)
        connection = _connect_to_busy(path, deadline)
        try:
            owner.check(connection)
        except BaseException:
            connection.close()
            raise
    except TimeoutError:
        raise
    except OSError as error:
        raise NotConnectedError(f"cannot connect to {path}: {error}") from error
    return connection


def _connect_to_busy(path: str, deadline: Deadline) -> socket.socket:
    """Connects to a Unix socket, whose process may have a full accept queue."""
    while True:
        connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            connection.settimeout(deadline.remaining())
            connection.connect(path)
        except TimeoutError:
            connection.close()
            raise
        except OSError as error:
            connection.close()
            if error.errno != errno.EAGAIN:
                raise
            # The process serves many other clients. Linux blocks in connect only for a socket
            # without a deadline.
            deadline.sleep(_BUSY_INTERVAL)
        except BaseException:
            connection.close()
            raise
        else:
            return connection
