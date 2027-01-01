"""The user whose process a client expects at the path of a socket.

A client can have more rights than the process that it talks to. For example, root controls a VM
whose process has a user of its own, and the socket is in a directory of this user. The path alone
then does not determine the process.
"""

import errno
import os
import socket
import stat
import struct
import sys
from collections.abc import Callable

_MAX_LINKS = 40
"""The maximum number of symbolic links in a path, which is that of Linux."""

# The directory is open only for the search of its entries.
_SEARCH: int = getattr(os, "O_PATH" if sys.platform == "linux" else "O_SEARCH", os.O_RDONLY)

# These options are not in the module socket for each system.
_SOL_LOCAL = 0
_LOCAL_PEERCRED = 1
_SIZE_OF_XUCRED = 76


class SocketOwner:
    """The user that the process at a socket must have.

    A socket of root or of the current user has no requirement, because no other user could have
    created it.
    """

    def __init__(self, user: int | None) -> None:
        self._user = user

    @classmethod
    def of(cls, path: str) -> "SocketOwner":
        """Determines the user from the owner of the socket at a path.

        It follows a symbolic link only if root or the current user controls it, and raises a
        :class:`PermissionError` for any other link.
        """
        trusted = (0, os.geteuid())
        return cls.with_trusted(path, lambda user: user in trusted)

    @classmethod
    def with_trusted(cls, path: str, is_trusted: Callable[[int], bool]) -> "SocketOwner":
        """Does the same, but follows only the links of users that are trusted."""
        user = _owner_of(path, is_trusted)
        return cls(None if is_trusted(user) else user)

    def check(self, connection: socket.socket) -> None:
        """Checks that the process at the other end of a new connection has this user."""
        if self._user is None:
            return
        user = _user_of_peer(connection)
        if user != self._user:
            raise PermissionError(
                errno.EACCES,
                f"the socket belongs to the user {self._user}, "
                f"but the user of the process is {user}",
            )


def _owner_of(path: str, is_trusted: Callable[[int], bool]) -> int:
    """Returns the owner of the file at a path.

    Each directory is opened relative to the previous one, so a concurrent replacement of a
    directory by a link has no effect.
    """
    directory = _open_directory("/" if path.startswith("/") else ".", None)
    try:
        rest = _steps_of(path)
        links = 0
        while rest:
            name = rest.pop(0)
            status = os.stat(name, dir_fd=directory, follow_symlinks=False)
            following = name
            if stat.S_ISLNK(status.st_mode):
                # The owner of the directory could replace the link after this check.
                for user in (status.st_uid, os.stat(directory).st_uid):
                    if not is_trusted(user):
                        reason = f"a symbolic link that the user {user} controls"
                        raise PermissionError(errno.EACCES, f"{name!r} in the path is {reason}")
                links += 1
                if links > _MAX_LINKS:
                    raise OSError(errno.ELOOP, os.strerror(errno.ELOOP))
                target = os.readlink(name, dir_fd=directory)
                rest = _steps_of(target) + rest
                following = "/" if target.startswith("/") else "."
            elif not rest:
                return status.st_uid
            opened = _open_directory(following, directory)
            os.close(directory)
            directory = opened
    finally:
        os.close(directory)
    raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT))


def _open_directory(name: str, parent: int | None) -> int:
    flags = _SEARCH | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    return os.open(name, flags, dir_fd=parent)


def _steps_of(path: str) -> list[str]:
    return [step for step in path.split("/") if step not in ("", ".")]


def _user_of_peer(connection: socket.socket) -> int:
    """Returns the user of the process at the other end of a connection."""
    if sys.platform == "linux":
        credentials = connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
        _, user, _ = struct.unpack("iII", credentials)
    else:
        credentials = connection.getsockopt(_SOL_LOCAL, _LOCAL_PEERCRED, _SIZE_OF_XUCRED)
        _, user = struct.unpack_from("II", credentials)
    return int(user)
