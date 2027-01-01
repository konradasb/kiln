"""Sockets that this program has created for other processes.

Once no process listens on a socket, another program can replace it at the same path, for example to
start a VM there. A cleanup must neither remove the new socket nor send it requests.
"""

import os
from pathlib import Path


class CreatedSocket:
    """A socket that this program has created.

    The program must still listen on it at the time of this object's creation, so that no other
    program can have replaced it.
    """

    def __init__(self, path: str) -> None:
        self.path = path
        """The path."""
        self._identity = _identity_of(path)

    def is_present(self) -> bool:
        """Returns whether the socket is still at its path."""
        try:
            return _identity_of(self.path) == self._identity
        except OSError:
            return False

    def remove(self) -> None:
        """Removes the socket, unless its path is free or belongs to another one."""
        if self.is_present():
            Path(self.path).unlink(missing_ok=True)


def _identity_of(path: str) -> tuple[int, int, int]:
    """Returns what distinguishes a file from a later one at the same path."""
    status = os.lstat(path)
    # Some file systems give the number of a removed file to the next one. The last modification of
    # a socket is its creation.
    return status.st_dev, status.st_ino, status.st_mtime_ns
