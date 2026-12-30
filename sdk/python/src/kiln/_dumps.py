"""New files for the process of a VM, which cannot open any, and the content of crash dumps."""

import contextlib
import http.client
import os
import re
from collections.abc import Iterator
from typing import Protocol

from ._models import Dump
from .errors import ConnectionLostError, InvalidResponseError

_PIECE = 1 << 18
_HEADER_SIZE = 64
_ENTRY_SIZE = 56
_NOTES = 4
_MAX_NOTES_SIZE = 16 << 20
"""The maximum size of all notes that are read from a dump."""


class Input(Protocol):
    """A response with a body."""

    def read(self, size: int, /) -> bytes:
        """Returns the next bytes, or none at the end."""


@contextlib.contextmanager
def new_file(path: "str | os.PathLike[str]") -> Iterator[int]:
    """Creates a file that only this user can access. An error removes it."""
    file = os.open(path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        yield file
    except BaseException:
        os.unlink(path)
        raise
    finally:
        os.close(file)


def store(source: Input, file: int) -> Dump:
    """Stores a dump, and verifies that it is complete."""
    size = 0
    while piece := _read_piece(source):
        view = memoryview(piece)
        while view:
            written = os.write(file, view)
            view = view[written:]
            size += written
    dump = _read(file, size)
    os.fsync(file)
    return dump


def _read_piece(source: Input) -> bytes:
    try:
        return source.read(_PIECE)
    except TimeoutError:
        raise
    except (OSError, http.client.HTTPException) as error:
        raise ConnectionLostError(f"the connection ended early: {error}") from error


def _read(file: int, size: int) -> Dump:
    """Returns the description of a stored dump.

    An interrupted connection looks like the end of the dump, but the start of the dump contains
    its size.
    """
    header = os.pread(file, _HEADER_SIZE, 0)
    if len(header) < _HEADER_SIZE or not header.startswith(b"\x7fELF"):
        raise InvalidResponseError("the response is not a complete crash dump")
    count = int.from_bytes(header[56:58], "little")
    table = os.pread(file, count * _ENTRY_SIZE, _HEADER_SIZE)
    dump = Dump()
    expected = 0
    # A hostile sender could otherwise have the same notes read thousands of times.
    unread = _MAX_NOTES_SIZE
    for start in range(0, len(table), _ENTRY_SIZE):
        entry = table[start : start + _ENTRY_SIZE]
        kind, position, content_size = (
            int.from_bytes(entry[field], "little")
            for field in (slice(0, 4), slice(8, 16), slice(32, 40))
        )
        expected = max(expected, position + content_size)
        if kind == _NOTES and position + content_size <= size and content_size <= unread:
            unread -= content_size
            dump.kernel = _kernel_release(os.pread(file, content_size, position))
    if len(table) < count * _ENTRY_SIZE or expected != size:
        raise InvalidResponseError(f"the crash dump is incomplete: {size} of {expected} bytes")
    return dump


def _kernel_release(notes: bytes) -> str | None:
    """Returns the release in the description of a kernel, which the guest controls."""
    release = re.search(rb"OSRELEASE=([!-~]{1,64})\n", notes)
    return release[1].decode() if release else None
