"""Reads snapshot streams, which a VM on another host sends in its response.

https://github.com/konradasb/kiln/blob/main/docs/snapshot-format.md describes the format.
"""

import http.client
import json
import os
import select
import zlib
from collections.abc import Callable
from typing import Any, Protocol

from ._connection import Deadline
from ._documents import from_plain
from ._models import Snapshot
from ._snapshots import NewSnapshot, is_usable_id
from .errors import ConnectionLostError, InvalidResponseError
from .sizes import format_size

_STREAM_FORMAT = 1
_MAX_LINE_SIZE = 4 << 10
_MAX_STATE_SIZE = (256 << 20) + 4097
"""The maximum size of the file ``state``, which is the same in Kiln."""
_PIECE_SIZE = 1 << 20


class Input(Protocol):
    """The body of a response."""

    def read(self, size: int, /) -> bytes:
        """Reads up to this many bytes, or none at the end."""

    def readline(self, limit: int, /) -> bytes:
        """Reads up to and including the end of a line."""


class SnapshotStream:
    """A stream of which the file ``state`` has been read.

    ``copy`` is called with everything that is read from the input.
    """

    def __init__(self, source: Input, copy: Callable[[bytes], None] = lambda _: None) -> None:
        self._source = source
        self._copy = copy
        self._checksum = 0
        preamble = self._read_record()
        stream_format = _integer(preamble, "kiln_snapshot_stream")
        if stream_format != _STREAM_FORMAT:
            raise _damaged(f"its format is {stream_format}")
        self.state = self._read_state()
        """The content of ``state``."""
        self.snapshot = _snapshot_in(self.state)
        """The snapshot in the stream."""

    def read_files(
        self, begin_file: Callable[[str, int], None], write_data: Callable[[int, bytes], None]
    ) -> None:
        """Passes on all other files: the name and size of each, and positions with their data.

        Content that is not passed on is zeros. The stream is known to be complete and undamaged
        only once this has returned.
        """
        expected = ["changed-pages"] if self.snapshot.parent is not None else []
        expected += ["memory", *(f"disk-{disk}" for disk in self.snapshot.disks)]
        # The size of the current file, and the end of the content that it has so far.
        size = end = 0
        while True:
            record = self._read_record()
            match record:
                case {"file": {"name": name} as file}:
                    if not expected or name != expected.pop(0):
                        raise _damaged("it has an unexpected file")
                    size, end = _integer(file, "bytes"), 0
                    if name == "memory" and format_size(size) != self.snapshot.memory_size:
                        raise _damaged("its memory has the wrong size")
                    begin_file(name, size)
                case {"data": dict(data)}:
                    position, length = _integer(data, "position"), _integer(data, "bytes")
                    if position < end or length > size - position:
                        raise _damaged("a block of data is out of place")
                    end = position + length
                    while position < end:
                        piece = self._read_exactly(min(end - position, _PIECE_SIZE))
                        write_data(position, piece)
                        position += len(piece)
                case {"end": _} if expected:
                    raise _damaged("it lacks a file")
                case {"end": _}:
                    return
                case _:
                    raise _damaged("a record is invalid")

    def _read_state(self) -> bytes:
        match self._read_record():
            case {"file": {"name": "state"} as file}:
                size = _integer(file, "bytes")
            case _:
                size = _MAX_STATE_SIZE + 1
        if size > _MAX_STATE_SIZE:
            raise _damaged("it does not start with the state")
        state = bytearray()
        while len(state) < size:
            match self._read_record():
                case {"data": {"position": position} as data} if position == len(state):
                    end = position + _integer(data, "bytes")
                case _:
                    end = 0
            if not len(state) < end <= size:
                raise _damaged("its state has a gap")
            # Memory is allocated only for data that arrives, not for a size that is claimed.
            while len(state) < end:
                state += self._read_exactly(min(end - len(state), _PIECE_SIZE))
        return bytes(state)

    def _read_record(self) -> dict[str, Any]:
        """Reads a line. The checksum in the last one is verified."""
        line = self._read(lambda: self._source.readline(_MAX_LINE_SIZE))
        if not line.endswith(b"\n"):
            if len(line) == _MAX_LINE_SIZE:
                raise _damaged("a line is too long")
            raise ConnectionLostError("the snapshot stream is incomplete")
        try:
            record = json.loads(line)
        except (ValueError, RecursionError) as error:
            raise _damaged("a record is invalid") from error
        if not isinstance(record, dict):
            raise _damaged("a record is invalid")
        if "end" in record and record["end"] != {"crc32": f"{self._checksum:08x}"}:
            raise _damaged("the checksum does not match")
        self._checksum = zlib.crc32(line, self._checksum)
        return record

    def _read_exactly(self, size: int) -> bytes:
        pieces = []
        while size:
            missing = size
            piece = self._read(lambda: self._source.read(missing))  # noqa: B023
            if not piece:
                raise ConnectionLostError("the snapshot stream is incomplete")
            pieces.append(piece)
            size -= len(piece)
            self._checksum = zlib.crc32(piece, self._checksum)
        return b"".join(pieces)

    def _read(self, read: Callable[[], bytes]) -> bytes:
        try:
            content = read()
        except TimeoutError:
            raise
        except (OSError, http.client.HTTPException) as error:
            raise ConnectionLostError(f"the connection ended early: {error}") from error
        self._copy(content)
        return content


def store(source: Input, directory: "str | os.PathLike[str]") -> Snapshot:
    """Stores a stream in a new directory. No directory is left if this fails."""
    stream = SnapshotStream(source)
    snapshot = stream.snapshot
    with NewSnapshot(directory, snapshot.disks, snapshot.parent) as new:
        file = -1

        def begin_file(name: str, size: int) -> None:
            nonlocal file
            file = new.file(name)
            os.ftruncate(file, size)

        def write_data(position: int, content: bytes) -> None:
            _write_at(file, position, content)

        stream.read_files(begin_file, write_data)
        # `state` makes the snapshot complete, so it is written after the others are on disk.
        new.sync()
        _write_at(new.file("state"), 0, stream.state)
        new.sync()
        new.keep()
    return snapshot


def copy(source: Input, output: int, deadline: Deadline) -> Snapshot:
    """Writes a stream to an open file, and verifies that it is complete."""
    stream = SnapshotStream(source, lambda content: _write_all(output, content, deadline))
    stream.read_files(lambda _name, _size: None, lambda _position, _content: None)
    return stream.snapshot


def _write_at(file: int, position: int, content: bytes) -> None:
    view = memoryview(content)
    while view:
        written = os.pwrite(file, view, position)
        view = view[written:]
        position += written


def _write_all(output: int, content: bytes, deadline: Deadline) -> None:
    """Writes to a file that may be a pipe whose reader has stopped."""
    view = memoryview(content)
    ready = select.poll()
    ready.register(output, select.POLLOUT)
    while view:
        remaining = deadline.remaining()
        if not ready.poll(None if remaining is None else remaining * 1000):
            continue
        # A larger piece could block although the file is ready.
        piece = view if remaining is None else view[: select.PIPE_BUF]
        view = view[os.write(output, piece) :]


def _snapshot_in(state: bytes) -> Snapshot:
    """Returns the snapshot that the first line of ``state`` describes."""
    # Kiln has this limit too. It also limits the number of disks, each of which has an open file.
    if b"\n" not in state[:_MAX_LINE_SIZE]:
        raise _damaged("the first line of its state is too long")
    try:
        header = json.loads(state.split(b"\n", 1)[0])
        disks = [disk["id"] for disk in header.get("disks", [])]
        size = format_size(_integer(header, "memory_bytes"))
        fields = {**header, "memory_size": size, "disks": disks}
        snapshot: Snapshot = from_plain(Snapshot, fields)
    except (ValueError, LookupError, TypeError, AttributeError, RecursionError) as error:
        raise _damaged(f"its state is invalid: {error!r}") from error
    if len(set(disks)) < len(disks):
        raise _damaged("it has a disk twice")
    for disk in disks:
        if not is_usable_id(disk):
            raise _damaged(f"a disk has the ID {disk!r:.80}")
    return snapshot


def _integer(document: dict[str, Any], name: str) -> int:
    value = document.get(name)
    # A larger number is no size of a file.
    if type(value) is not int or not 0 <= value < 1 << 63:
        raise _damaged(f"{name} is {value!r:.80}")
    return value


def _damaged(problem: str) -> InvalidResponseError:
    return InvalidResponseError(f"the snapshot stream is damaged: {problem}")
