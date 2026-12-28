"""Connects a new device to the process that serves it: a disk server or a vhost-user back end.

The process of a running VM can neither open the socket of this process nor wait for its answer.
This program therefore connects, and passes the connection.
"""

import errno
import json
import os
import select
import socket
import sys

from ._models import DiskServerSpec

_VERSION = 1
"""The version of the protocol, which ``docs/disk-server-protocol.md`` describes."""

_DEFAULT_TIMEOUT_MS = 60_000


def connect(path: str, server: DiskServerSpec) -> tuple[int, int]:
    """Requests an image, and waits until the server has answered.

    Returns the non-blocking connection with the unread answer, and the directory of the socket.
    """
    if sys.platform != "linux":
        raise OSError(errno.EOPNOTSUPP, "a disk server requires Linux", path)
    timeout_ms = server.timeout_ms or _DEFAULT_TIMEOUT_MS
    hello = {"hello": {"versions": [_VERSION], "image": server.image}}
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as connection:
        # The socket becomes non-blocking, which Kiln requires.
        connection.settimeout(timeout_ms / 1000)
        connection.connect(path)
        connection.send(json.dumps(hello).encode())
        answer = select.poll()
        answer.register(connection, select.POLLIN)
        if not answer.poll(timeout_ms):
            raise TimeoutError(f"the disk server at {path} did not answer within {timeout_ms} ms")
        return _files_of(connection, path)


def connect_to_back_end(path: str) -> tuple[int, int]:
    """Connects to the back end of a vhost-user device, without waiting for it.

    Returns the non-blocking connection, and the directory of the socket.
    """
    if sys.platform != "linux":
        raise OSError(errno.EOPNOTSUPP, "a vhost-user device requires Linux", path)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.setblocking(False)
        connection.connect(path)
        return _files_of(connection, path)


def _files_of(connection: socket.socket, path: str) -> tuple[int, int]:
    """Returns the descriptor of a connection, and the directory of the socket at this path."""
    if sys.platform != "linux":
        raise OSError(errno.EOPNOTSUPP, "O_PATH requires Linux", path)
    # The access to the socket does not require the permission to list its directory.
    directory = os.open(os.path.dirname(path), os.O_PATH | os.O_DIRECTORY)
    return connection.detach(), directory
