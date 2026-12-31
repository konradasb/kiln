"""TLS connections to ``kiln expose`` or a gateway on another host."""

import contextlib
import errno
import os
import queue
import re
import select
import socket
import ssl
import sys
import threading
import time
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any

from ._remote_address import parse_remote_address
from .errors import KilnError, NotConnectedError

if TYPE_CHECKING:
    from ._connection import Deadline

_PIECE_SIZE = 16 << 10
"""The number of bytes that are relayed at once, which is the size of a TLS record."""

_DELIVERY_TIMEOUT = 10.0
"""The seconds for the host to accept more input after the user has closed the socket of a relay.

The host then has the same time to close the connection.
"""

_ACCESS_TOKEN = re.compile("[A-Za-z0-9._~+/=-]+")
"""A token of RFC 6750. Any other character could change the request."""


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
        context = _new_context()
        try:
            # Without a password, OpenSSL would ask for that of an encrypted key on the terminal.
            context.load_cert_chain(self.certificate, self.key, password="")
        except OSError as error:
            raise KilnError(
                f"cannot use the certificate in {os.fspath(self.certificate)} with the key in "
                f"{os.fspath(self.key)}: {error}"
            ) from error
        _trust(context, self.host_authority)
        return context

    def _headers(self) -> dict[str, str]:
        """Returns the headers that identify the client, which are none with a certificate."""
        return {}


@dataclass(frozen=True, kw_only=True)
class TokenCredentials:
    """The credentials of a client for a gateway that identifies its clients by access tokens."""

    token: str = field(repr=False)
    """The access token, which the client sends as a bearer token (RFC 6750).

    White space at both ends is ignored, so the content of a file can be used unchanged.
    """

    host_authority: "str | os.PathLike[str] | None" = None
    """The certificates of the authorities that sign the certificate of the gateway.

    The client then trusts no other authority. Without this file, the client trusts the authorities
    of the operating system.
    """

    def _context(self) -> ssl.SSLContext:
        context = _new_context()
        if self.host_authority is None:
            context.load_default_certs()
        else:
            _trust(context, self.host_authority)
        return context

    def _headers(self) -> dict[str, str]:
        """Returns the headers that identify the client."""
        token = self.token.strip()
        if not _ACCESS_TOKEN.fullmatch(token):
            # The error must not contain the token.
            raise ValueError(
                "the access token is empty or contains a character that is not allowed in a token"
            )
        return {"Authorization": f"Bearer {token}"}


def _new_context() -> ssl.SSLContext:
    """Returns a TLS configuration that trusts no authority yet."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    context.set_alpn_protocols(["http/1.1"])
    return context


def _trust(context: ssl.SSLContext, authority: "str | os.PathLike[str]") -> None:
    """Adds the certificates of the authorities in a file."""
    try:
        context.load_verify_locations(authority)
    except OSError as error:
        raise KilnError(f"cannot use the authority in {os.fspath(authority)}: {error}") from error


class RemoteHost:
    """A ``kiln expose`` or a gateway on another host."""

    def __init__(self, address: str, credentials: Credentials | TokenCredentials) -> None:
        self._address = parse_remote_address(address)
        self.base_path = self._address.base_path
        """The path before that of the API."""
        self.headers = {"Host": self._address.host_header, **credentials._headers()}
        """The headers of each request. They can contain an access token for this host."""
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
                    server_hostname=self._address.host,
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
        except OSError as error:
            # The kernel has a time limit of its own, which is not that of the request.
            if isinstance(error, TimeoutError) and error.errno != errno.ETIMEDOUT:
                raise
            raise NotConnectedError(f"cannot connect to {self._address}: {error}") from error
        return encrypted

    def _connect_to_any(self, deadline: "Deadline") -> socket.socket:
        """Connects to the first address of the host that accepts the connection.

        An address that does not answer leaves enough time for the others.
        """
        failure = OSError("the host has no address")
        addresses = _resolve(self._address.host, self._address.port, deadline)
        for index, (family, kind, protocol, _, address) in enumerate(addresses):
            try:
                connection = socket.socket(family, kind, protocol)
            except OSError as error:
                # The host may lack a family, such as IPv6.
                failure = error
                continue
            try:
                attempt = deadline.of_first_attempt(len(addresses) - index)
                connection.settimeout(attempt.remaining())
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


def _resolve(host: str, port: int, deadline: "Deadline") -> list[Any]:
    """Returns the results of ``getaddrinfo``, which has no time limit of its own."""
    remaining = deadline.remaining()
    if remaining is None:
        return socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
    results: queue.SimpleQueue[list[Any] | OSError] = queue.SimpleQueue()

    def resolve() -> None:
        try:
            results.put(socket.getaddrinfo(host, port, type=socket.SOCK_STREAM))
        except OSError as error:
            results.put(error)

    threading.Thread(target=resolve, name="kiln-resolver", daemon=True).start()
    try:
        result = results.get(timeout=remaining)
    except queue.Empty:
        raise TimeoutError("the time limit was exceeded") from None
    if isinstance(result, OSError):
        raise result
    return result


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
    ends with the connection, or once the user has closed the socket or its writing half and the
    host has received the input. An error closes the connection.
    """
    try:
        user, relay_end = socket.socketpair()
        try:
            relay = threading.Thread(
                target=_Relay(encrypted, relay_end).run, name="kiln-relay", daemon=True
            )
            relay.start()
        except BaseException:
            user.close()
            relay_end.close()
            raise
    except BaseException:
        encrypted.close()
        raise
    return user


class _Relay:
    """A TLS connection, and the relay's end of the pair of Unix sockets."""

    def __init__(self, network: ssl.SSLSocket, user: socket.socket) -> None:
        self._network = network
        self._user = user
        self._output = b""
        """Data that the user has not accepted yet."""
        self._input = b""
        """Data that the host has not accepted yet."""
        self._end_of_delivery: float | None = None
        """The time limit for the input of a user that has closed the socket."""

    def run(self) -> None:
        """Relays until one side ends."""
        # An error of the network ends the connection to the user, as it would without TLS.
        with self._network, self._user, contextlib.suppress(OSError):
            self._network.setblocking(False)
            self._user.setblocking(False)
            while self._receive_output():
                has_printed = self._print_output()
                if not self._read_input():
                    self._user.close()
                    self._end_input()
                    return
                has_sent = self._send_input()
                if not has_printed and not has_sent:
                    self._wait()

    def _receive_output(self) -> bool:
        """Receives output if there is none left. Returns whether the connection continues."""
        if not self._output:
            with contextlib.suppress(ssl.SSLWantReadError, ssl.SSLWantWriteError):
                self._output = self._network.recv(_PIECE_SIZE)
                return bool(self._output)
        return True

    def _print_output(self) -> bool:
        """Passes output to the user. Returns whether there was progress."""
        if not self._output:
            return False
        if self._end_of_delivery is not None:
            self._output = b""
            return True
        try:
            self._output = self._output[self._user.send(self._output) :]
        except BlockingIOError:
            return False
        except OSError:
            # The host still receives the input from before.
            self._note_departure()
        return True

    def _read_input(self) -> bool:
        """Reads input if there is none left. Returns whether there can be more."""
        if not self._input:
            try:
                self._input = self._user.recv(_PIECE_SIZE)
            except BlockingIOError:
                return True
            except ConnectionResetError:
                # The user has closed the socket without reading all output.
                return False
        return bool(self._input)

    def _send_input(self) -> bool:
        """Sends input to the host. Returns whether there was progress."""
        if not self._input:
            return False
        try:
            self._input = self._input[self._network.send(self._input) :]
        except (ssl.SSLWantReadError, ssl.SSLWantWriteError):
            return False
        return True

    def _note_departure(self) -> None:
        """Notes that the user has closed the socket."""
        if self._end_of_delivery is None:
            self._end_of_delivery = time.monotonic() + _DELIVERY_TIMEOUT

    def _wait(self) -> None:
        """Waits until one of the sockets is ready for what the relay needs."""
        poll = select.poll()
        network_events = (0 if self._output else select.POLLIN) | (
            select.POLLOUT if self._input else 0
        )
        if network_events:
            # A lost connection is reported even without any event, before the user has all output.
            poll.register(self._network, network_events)
        if self._end_of_delivery is not None:
            remaining = self._end_of_delivery - time.monotonic()
            if remaining <= 0 or not poll.poll(remaining * 1000):
                raise TimeoutError("the host does not accept the input")
            return
        user_events = (0 if self._input else select.POLLIN) | (
            select.POLLOUT if self._output else 0
        )
        poll.register(self._user, user_events)
        number = self._user.fileno()
        if any(file == number and events & select.POLLHUP for file, events in poll.poll()):
            self._note_departure()

    def _end_input(self) -> None:
        """Closes the stream to the host, and discards output until the host closes the connection.

        If output arrived after a complete close, the kernel would reset the connection, and the
        host could lose the last input.
        """
        with contextlib.suppress(OSError):
            # Sends the end of the TLS stream, and does not wait for that of the host.
            self._network.unwrap()
        self._network.shutdown(socket.SHUT_WR)
        end = time.monotonic() + _DELIVERY_TIMEOUT
        while (remaining := end - time.monotonic()) > 0:
            self._network.settimeout(remaining)
            if not self._network.recv(_PIECE_SIZE):
                return
