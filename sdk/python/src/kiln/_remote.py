"""TLS connections to ``kiln expose`` on another host."""

import contextlib
import os
import select
import socket
import ssl
import sys
import threading
from dataclasses import dataclass
from typing import TYPE_CHECKING

from .errors import KilnError, NotConnectedError

if TYPE_CHECKING:
    from ._connection import Deadline

_PIECE_SIZE = 16 << 10
"""The number of bytes that are relayed at once, which is the size of a TLS record."""


@dataclass(frozen=True, kw_only=True)
class Credentials:
    """The PEM files of a client on another host.

    https://github.com/konradasb/kiln/blob/main/docs/remote-access.md describes how to create them.
    """

    certificate: "str | os.PathLike[str]"
    """The certificate chain of the client, starting with its own certificate."""

    key: "str | os.PathLike[str]"
    """The private key of the client's certificate."""

    host_authority: "str | os.PathLike[str]"
    """The certificates of the authorities that sign host certificates.

    The client trusts no other authority, not even those of the operating system.
    """

    def _context(self) -> ssl.SSLContext:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.minimum_version = ssl.TLSVersion.TLSv1_3
        context.set_alpn_protocols(["http/1.1"])
        try:
            # Without a password, OpenSSL would ask for that of an encrypted key on the terminal.
            context.load_cert_chain(self.certificate, self.key, password="")
        except OSError as error:
            raise KilnError(
                f"cannot use the certificate in {os.fspath(self.certificate)} with the key in "
                f"{os.fspath(self.key)}: {error}"
            ) from error
        try:
            context.load_verify_locations(self.host_authority)
        except OSError as error:
            raise KilnError(
                f"cannot use the authority in {os.fspath(self.host_authority)}: {error}"
            ) from error
        return context


class RemoteHost:
    """A ``kiln expose`` on another host."""

    def __init__(self, address: str, credentials: Credentials) -> None:
        host, _, port = address.rpartition(":")
        if host.startswith("[") and host.endswith("]"):
            host = host[1:-1]
        elif ":" in host:
            # Without brackets, the last part of an IPv6 address would be taken for the port.
            host = ""
        if not (host and port.isascii() and port.isdigit() and int(port) < 1 << 16):
            raise ValueError(f"{address!r} is not an address such as '10.0.0.2:7443'")
        self.address = address
        self._host = host
        self._port = int(port)
        self._context = credentials._context()

    def connect(self, deadline: "Deadline") -> ssl.SSLSocket:
        """Opens a connection, and verifies the certificate of the host.

        The host verifies the certificate of this client after that. A client that it refuses
        learns that from its first read, as TLS 1.3 specifies.
        """
        try:
            connection = self._connect_to_any(deadline)
            try:
                _set_options(connection)
                encrypted = self._context.wrap_socket(
                    connection,
                    server_hostname=self._host,
                    do_handshake_on_connect=False,
                    suppress_ragged_eofs=False,
                )
            except BaseException:
                connection.close()
                raise
            try:
                encrypted.settimeout(deadline.remaining())
                encrypted.do_handshake()
            except BaseException:
                encrypted.close()
                raise
        except TimeoutError:
            # The network has a time limit of its own, which is not that of the request.
            deadline.remaining()
            raise
        except OSError as error:
            raise NotConnectedError(f"cannot connect to {self.address}: {error}") from error
        return encrypted

    def _connect_to_any(self, deadline: "Deadline") -> socket.socket:
        """Connects to the first address of the host that accepts the connection."""
        failure = OSError("the host has no address")
        for family, kind, protocol, _, address in socket.getaddrinfo(
            self._host, self._port, type=socket.SOCK_STREAM
        ):
            connection = socket.socket(family, kind, protocol)
            try:
                connection.settimeout(deadline.remaining())
                connection.connect(address)
            except OSError as error:
                connection.close()
                deadline.remaining()
                failure = error
            except BaseException:
                connection.close()
                raise
            else:
                return connection
        raise failure


def _set_options(connection: socket.socket) -> None:
    """Has the kernel detect a host that disappeared, after two minutes."""
    connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    connection.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1)
    if sys.platform == "darwin":
        idle_time = socket.TCP_KEEPALIVE
    else:
        idle_time = socket.TCP_KEEPIDLE
    connection.setsockopt(socket.IPPROTO_TCP, idle_time, 60)
    connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPINTVL, 10)
    connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPCNT, 6)


def relay_connection(encrypted: ssl.SSLSocket) -> socket.socket:
    """Returns a Unix socket that stands for an upgraded TLS connection, such as a console.

    The user of a console waits for it together with other files, and reads and writes it from
    different threads. A TLS connection supports neither, so a thread relays the bytes. The relay
    ends with the connection, or once the user has closed the socket or its writing half.
    """
    user, relay_end = socket.socketpair()
    try:
        relay = threading.Thread(
            target=_relay, args=(encrypted, relay_end), name="kiln-relay", daemon=True
        )
        relay.start()
    except BaseException:
        user.close()
        relay_end.close()
        raise
    return user


def _relay(network: ssl.SSLSocket, user: socket.socket) -> None:
    # An error of one side ends the other, as it would without TLS.
    with network, user, contextlib.suppress(OSError):
        network.setblocking(False)
        user.setblocking(False)
        incoming = outgoing = b""
        while True:
            is_blocked = True
            if not incoming:
                with contextlib.suppress(ssl.SSLWantReadError, ssl.SSLWantWriteError):
                    incoming = network.recv(_PIECE_SIZE)
                    if not incoming:
                        return
            if incoming:
                with contextlib.suppress(BlockingIOError):
                    incoming = incoming[user.send(incoming) :]
                    is_blocked = False
            if not outgoing:
                with contextlib.suppress(BlockingIOError):
                    outgoing = user.recv(_PIECE_SIZE)
                    if not outgoing:
                        return
            if outgoing:
                with contextlib.suppress(ssl.SSLWantReadError, ssl.SSLWantWriteError):
                    outgoing = outgoing[network.send(outgoing) :]
                    is_blocked = False
            if is_blocked:
                _wait(network, user, has_incoming=bool(incoming), has_outgoing=bool(outgoing))


def _wait(
    network: ssl.SSLSocket, user: socket.socket, *, has_incoming: bool, has_outgoing: bool
) -> None:
    """Waits until one of the sockets is ready for what the relay needs."""
    poll = select.poll()
    network_events = (0 if has_incoming else select.POLLIN) | (
        select.POLLOUT if has_outgoing else 0
    )
    if network_events:
        # A lost connection is reported even without any event, before the user has all
        # incoming data.
        poll.register(network, network_events)
    poll.register(
        user, (0 if has_outgoing else select.POLLIN) | (select.POLLOUT if has_incoming else 0)
    )
    poll.poll()
