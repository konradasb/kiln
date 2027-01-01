"""Messages of the guest agent, described in ``docs/guest-agent.md`` of the Kiln repository."""

import json
import re
import struct
from enum import IntEnum
from typing import Any, NoReturn

from ._connection import Connection, is_ended_by_peer
from .errors import (
    AgentError,
    ConnectionLostError,
    GuestConnectionResetError,
    GuestFileNotFoundError,
    GuestPermissionError,
    PortClosedError,
)

MAX_CONTENT_SIZE = 64 << 10
"""The maximum size of the content of a message."""

HEADER = struct.Struct("<BI")
"""The kind of a message and the size of its content."""

CONTROL_CHARACTER = re.compile("[\x00-\x1f\x7f-\x9f]")
"""A character with which a guest could control the terminal in which a program prints an error."""


class Kind(IntEnum):
    """The kind of a message."""

    REQUEST = 1
    CONTROL = 2
    ENTRY = 3
    INPUT = 4
    OUTPUT = 5
    ERROR_OUTPUT = 6
    ENDED = 7
    REFUSED = 8
    CONNECTED = 9


def message_of(kind: Kind, content: bytes) -> bytes:
    """Returns the bytes of a message."""
    if len(content) > MAX_CONTENT_SIZE:
        raise ValueError(f"a message with {len(content)} bytes is too large")
    return HEADER.pack(kind, len(content)) + content


def send(connection: Connection, kind: Kind, content: bytes) -> None:
    """Sends a message."""
    connection.send(message_of(kind, content))


def send_document(connection: Connection, kind: Kind, document: dict[str, Any]) -> None:
    """Sends a message with JSON content."""
    send(connection, kind, json.dumps(document, separators=(",", ":")).encode())


def send_request(connection: Connection, request: dict[str, Any]) -> None:
    """Sends a request, unless the agent has closed the connection.

    The agent has then probably sent the reason, which the caller receives next.
    """
    try:
        send_document(connection, Kind.REQUEST, request)
    except OSError as error:
        if not is_ended_by_peer(error):
            raise


def receive(connection: Connection) -> tuple[int, bytes]:
    """Receives the next message of the guest."""
    try:
        kind, size = HEADER.unpack(connection.receive_exactly(HEADER.size))
        if size > MAX_CONTENT_SIZE:
            raise AgentError(f"the message size of {size} bytes exceeds the limit")
        return kind, connection.receive_exactly(size)
    except TimeoutError:
        raise
    except (OSError, ConnectionLostError) as error:
        raise AgentError(f"the connection to the guest agent ended early: {error}") from error


def read_document(content: bytes) -> dict[str, Any]:
    """Parses the JSON content of a message of the guest."""
    try:
        document = json.loads(content)
    except (ValueError, RecursionError) as error:
        raise AgentError(f"invalid message from the guest agent: {error}") from error
    if not isinstance(document, dict):
        raise AgentError("invalid message from the guest agent")
    return document


def fail(kind: int, content: bytes) -> NoReturn:
    """Raises the error for a message that ends the exchange."""
    if kind != Kind.REFUSED:
        raise AgentError(f"unexpected message of kind {kind} from the guest agent")
    refusal = read_document(content)
    reason = CONTROL_CHARACTER.sub("\ufffd", str(refusal.get("message")))
    message = f"the guest agent refused the request: {reason}"
    match refusal.get("reason"):
        case "not-found":
            raise GuestFileNotFoundError(message)
        case "not-permitted":
            raise GuestPermissionError(message)
        case "port-closed":
            raise PortClosedError(message)
        case "connection-reset":
            raise GuestConnectionResetError(message)
        case _:
            raise AgentError(message)
