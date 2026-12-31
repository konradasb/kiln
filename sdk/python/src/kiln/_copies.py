"""Copies files into and out of a guest, without trusting any name from the guest.

Each directory on the path of a file is opened separately, without following links. A guest
therefore cannot send a link first, and then a file through the link to another location.
"""

import contextlib
import os
import re
import stat
from collections.abc import Callable, Iterator
from typing import Any, TypeGuard

from ._connection import Connection, is_ended_by_peer
from ._messages import (
    MAX_CONTENT_SIZE,
    Kind,
    fail,
    read_document,
    receive,
    send,
    send_document,
    send_request,
)
from .errors import AgentError, CopyTooLargeError

_DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC
_ENTRY_SIZE = 4096
"""The size that each entry in a copied directory counts towards the maximum size.

It is the block size of common filesystems. Without it, a guest could create an unlimited number of
empty files.
"""

_NEW_FILE = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC


def copy_in(connection: Connection, source: str, target: str) -> None:
    """Sends a file or directory to the guest."""
    name = _split(source)[1]

    def send_all() -> None:
        for entry, path in _tree(source):
            _send_entry(connection, entry, path)

    _send_files(connection, target, name, send_all)


def write_file(connection: Connection, path: str, content: bytes, mode: int) -> None:
    """Sends the content of a file to the guest."""

    def send_all() -> None:
        send_document(connection, Kind.ENTRY, {"path": [], "mode": mode & 0o777, "kind": "file"})
        for start in range(0, len(content), MAX_CONTENT_SIZE):
            send(connection, Kind.INPUT, content[start : start + MAX_CONTENT_SIZE])

    # Without a name, the agent refuses a path that is a directory.
    _send_files(connection, path, "", send_all)


def _send_files(
    connection: Connection, target: str, name: str, send_all: Callable[[], None]
) -> None:
    """Sends files to a path in the guest. ``name`` is that of the copy in a directory."""
    broken: OSError | None = None
    try:
        send_document(connection, Kind.REQUEST, {"write_files": {"path": target, "name": name}})
        send_all()
        send(connection, Kind.INPUT, b"")
    except OSError as error:
        if not is_ended_by_peer(error):
            raise
        # The agent has closed the connection, and has probably sent the reason.
        broken = error
    kind, content = receive(connection)
    if kind != Kind.ENDED:
        fail(kind, content)
    if broken is not None:
        raise AgentError(f"the connection to the agent ended early: {broken}") from broken


def copy_out(connection: Connection, source: str, target: str, max_size: int | None) -> None:
    """Receives a file or directory from the guest."""
    _, name = _split(source)
    with contextlib.closing(_Destination(target, name, max_size)) as destination:
        send_request(connection, {"read_files": {"path": source}})
        while True:
            kind, content = receive(connection)
            if kind == Kind.ENTRY:
                destination.add(read_document(content))
            elif kind == Kind.OUTPUT:
                destination.write(content)
            elif kind == Kind.ENDED:
                destination.finish()
                return
            else:
                fail(kind, content)


def _split(path: str) -> tuple[str, str]:
    """Returns the directory of a path and the name in it, without a final ``/`` or ``/.``."""
    directory, name = os.path.split(re.sub(r"(?<=[^/])(/\.?)+$", "", path))
    if not _is_name(name):
        raise ValueError(f"{path!r} does not end with a valid name for a copy")
    return directory, name


def _is_name(name: object) -> TypeGuard[str]:
    """Returns whether a name is valid for an entry in a directory."""
    return _is_path(name) and name not in ("", ".", "..") and "/" not in name


def _is_path(text: object) -> TypeGuard[str]:
    """Returns whether a value from the guest can be a path."""
    try:
        return isinstance(text, str) and b"\0" not in os.fsencode(text)
    except UnicodeEncodeError:
        return False


def _tree(source: str) -> Iterator[tuple[list[str], str]]:
    """Returns the path components and the path of each file. A directory precedes its entries."""
    waiting: list[tuple[list[str], str]] = [([], os.path.realpath(source, strict=True))]
    while waiting:
        names, path = waiting.pop()
        yield names, path
        if stat.S_ISDIR(os.lstat(path).st_mode):
            children = sorted(os.listdir(path), reverse=True)
            waiting += [([*names, child], os.path.join(path, child)) for child in children]


def _send_entry(connection: Connection, names: list[str], path: str) -> None:
    status = os.lstat(path)
    # The names above the copy are irrelevant.
    _check_unicode("".join(names), f"the name of {path!r}")
    entry: dict[str, Any] = {"path": names, "mode": stat.S_IMODE(status.st_mode) & 0o777}
    if stat.S_ISDIR(status.st_mode):
        send_document(connection, Kind.ENTRY, {**entry, "kind": "directory"})
    elif stat.S_ISLNK(status.st_mode):
        target = os.readlink(path)
        _check_unicode(target, f"the target of the link {path!r}")
        send_document(connection, Kind.ENTRY, {**entry, "kind": "link", "target": target})
    elif stat.S_ISREG(status.st_mode):
        # The file is opened first, so that the guest does not create a file without content after
        # an error.
        with open(path, "rb", buffering=0) as file:
            send_document(connection, Kind.ENTRY, {**entry, "kind": "file"})
            while content := file.read(MAX_CONTENT_SIZE):
                send(connection, Kind.INPUT, content)
    else:
        raise ValueError(f"{path} is neither a file, a directory nor a link")


def _check_unicode(text: str, description: str) -> None:
    """Fails if a message, which contains only Unicode, cannot contain this text."""
    try:
        text.encode()
    except UnicodeEncodeError as error:
        raise ValueError(f"{description} is not valid UTF-8") from error


class _Destination:
    """Creates the files that a guest sends."""

    def __init__(self, path: str, name: str, max_size: int | None) -> None:
        self._max_size = max_size
        self._size = 0
        self._file: int | None = None
        parent = path
        if not os.path.isdir(path):
            parent, name = _split(path)
        self._name = name
        self._has_started = False
        self._parent = os.open(parent or ".", _DIRECTORY)

    def close(self) -> None:
        try:
            self._close_file()
        finally:
            os.close(self._parent)

    def finish(self) -> None:
        """Checks that the guest has sent a file."""
        if not self._has_started:
            raise AgentError("the guest agent sent no file")

    def write(self, content: bytes) -> None:
        """Writes the next bytes of the current file."""
        if self._file is None:
            raise AgentError("the guest agent sent content without a file")
        self._count(len(content))
        view = memoryview(content)
        while view:
            view = view[os.write(self._file, view) :]

    def add(self, entry: dict[str, Any]) -> None:
        """Creates the next file, directory or link.

        It replaces an existing file or link, and adds to an existing directory.
        """
        self._close_file()
        names, mode = entry.get("path"), entry.get("mode")
        if not isinstance(names, list) or not all(map(_is_name, names)) or type(mode) is not int:
            raise AgentError(f"the guest agent sent the invalid file name {names!r:.80}")
        if names:
            self._count(_ENTRY_SIZE)
        # The setuid, setgid and sticky bits are removed.
        mode &= 0o777
        *directories, name = [self._name, *names]
        parent = os.dup(self._parent)
        try:
            for directory in directories:
                following = os.open(directory, _DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
                os.close(parent)
                parent = following
            self._make(parent, name, mode, entry)
            self._has_started = True
        finally:
            os.close(parent)

    def _make(self, parent: int, name: str, mode: int, entry: dict[str, Any]) -> None:
        match entry:
            case {"kind": "directory"}:
                try:
                    # The owner must be able to add the next entries.
                    os.mkdir(name, mode | 0o700, dir_fd=parent)
                except FileExistsError:
                    # The existing file must be a directory.
                    os.close(os.open(name, _DIRECTORY | os.O_NOFOLLOW, dir_fd=parent))
            case {"kind": "file"}:
                _remove(parent, name)
                self._file = os.open(name, _NEW_FILE, mode, dir_fd=parent)
            case {"kind": "link", "path": []}:
                # The next copy to the same path would follow the link.
                raise AgentError("the guest agent sent a link in place of the copy")
            case {"kind": "link", "target": target} if _is_path(target):
                _remove(parent, name)
                os.symlink(target, name, dir_fd=parent)
            case _:
                raise AgentError(
                    f"the guest agent sent an invalid file of the type {entry.get('kind')!r:.80}"
                )

    def _count(self, size: int) -> None:
        """Adds data of the guest to the size of the copy."""
        self._size += size
        if self._max_size is not None and self._size > self._max_size:
            raise CopyTooLargeError(
                f"the guest sent more than the maximum of {self._max_size} bytes for a copy"
            )

    def _close_file(self) -> None:
        if self._file is not None:
            file, self._file = self._file, None
            os.close(file)


def _remove(parent: int, name: str) -> None:
    """Removes a file or link that a new entry replaces.

    Other hard links to the file keep their content, and devices and pipes are not written to.
    """
    with contextlib.suppress(FileNotFoundError):
        os.unlink(name, dir_fd=parent)
