"""Connections from the host to programs in a guest."""

import os
import socket
import ssl
from collections.abc import Callable
from typing import TypeAlias

from ._connection import Connection, Deadline
from ._remote import relay_connection
from .errors import ConnectionLostError, KilnError, PortClosedError

Vsock: TypeAlias = Callable[[Deadline], Connection]
"""A function that opens a connection for the request of a guest port."""

INTERVAL = 0.002
"""The delay between attempts or checks."""

REMOTE_INTERVAL = 0.02
"""The delay for a VM on another host, where each attempt needs a TLS handshake."""

_MAX_RESPONSE_SIZE = 256


def connect_to_guest(
    vsock: "str | os.PathLike[str]", port: int, *, timeout: float | None = None
) -> socket.socket:
    """Connects to a vsock port of a guest through the socket in ``VsockSpec.socket``.

    This retries until a program in the guest listens on the port. After the timeout, in seconds, it
    raises a :class:`kiln.PortClosedError` if the guest is running, and a :class:`TimeoutError` if
    the guest does not respond. The timeout does not apply to the established connection.

    For a VM on another host, use :meth:`kiln.Client.connect_to_guest`.
    """
    return connect_to_port(vsock_at(vsock), port, timeout)


def vsock_at(path: "str | os.PathLike[str]") -> Vsock:
    """Returns the access to a guest through a vsock socket."""
    return lambda deadline: Connection(os.fspath(path), deadline)


def connect_to_port(vsock: Vsock, port: int, timeout: float | None) -> socket.socket:
    """Connects to a port, and returns the socket without a timeout."""
    connection = open_port(vsock, port, Deadline(timeout))
    connection.socket.settimeout(None)
    return connection.socket


def open_port(vsock: Vsock, port: int, deadline: Deadline) -> Connection:
    """Connects to a port like connect_to_guest, and returns the connection with its deadline.

    The socket of the connection is always a Unix socket. For a VM on another host, a thread relays
    the data between it and the TLS connection.
    """
    closed: PortClosedError | None = None
    while True:
        connection = None
        try:
            connection = vsock(deadline)
            _request_port(connection, port)
        except PortClosedError as error:
            closed = error
        except TimeoutError:
            if closed is None:
                raise
            raise closed from None
        else:
            if isinstance(connection.socket, ssl.SSLSocket):
                connection.socket = relay_connection(connection.socket)
            return connection
        is_remote = connection is not None and isinstance(connection.socket, ssl.SSLSocket)
        try:
            deadline.sleep(REMOTE_INTERVAL if is_remote else INTERVAL)
        except TimeoutError:
            raise closed from None


def _request_port(connection: Connection, port: int) -> None:
    """Requests a port, and closes the connection if the request fails."""
    try:
        connection.send_request(f"connect {port}\n".encode())
        # Exactly one line is read, because the following bytes belong to the connection with the
        # guest.
        answer = b""
        while len(answer) < _MAX_RESPONSE_SIZE and not answer.endswith(b"\n"):
            answer += connection.receive_exactly(1)
    except TimeoutError:
        connection.close()
        raise
    except OSError as error:
        connection.close()
        raise ConnectionLostError(f"the connection ended early: {error}") from error
    except BaseException:
        connection.close()
        raise
    if answer == b"connected\n":
        return
    connection.close()
    reason = answer.decode(errors="replace").strip().removeprefix("refused ")
    if reason == "port-closed":
        raise PortClosedError(f"no program in the guest listens on port {port}")
    raise KilnError(f"the connection to port {port} of the guest was refused: {reason}")
