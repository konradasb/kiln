"""New networks, such as those for the children of a fork."""

import array
import json
import os
import socket
import subprocess
import tempfile
from collections.abc import Sequence

from ._documents import from_plain, to_json
from ._models import NetworkSpec, NewNetwork, PassedFile
from .errors import InvalidResponseError, NetworkError
from .forks import ChildNetwork

_MAX_FILES = 253
_PIECE_SIZE = 16 << 10


def create_networks(
    card: NetworkSpec, count: int = 1, *, command: Sequence[str] = ("kiln",)
) -> list[ChildNetwork]:
    """Creates networks for a network card with the backend ``automatic`` or ``user``.

    The children of a fork need them, for example::

        card = client.vm("web").spec.networks[0]
        networks = kiln.create_networks(card, 2)
        children = [
            kiln.Child(f"web-{index}", f"/run/web-{index}.sock", networks={card.id: network})
            for index, network in enumerate(networks)
        ]
        client.fork("web", children)
        for network in networks:
            network.close()

    This runs the ``kiln`` program, which needs the same privileges as for a VM with this network. A
    network exists until all of its files are closed. A VM has its own copies of them, so close the
    networks after the fork.

    A ``user`` network publishes the ``ports`` of the card. The parent of a fork still uses its
    ports, so remove or change them for a child, and create one network at a time.

    Args:
        card: The network card.
        count: The number of networks.
        command: The program, and arguments that precede those of this function.

    Raises:
        NetworkError: The networks cannot be created.

    """
    document = to_json(card).decode()
    arguments = [*command, "network", "create", "--count", str(count), document]
    files: list[int] = []
    try:
        data = _run(arguments, files)
        try:
            networks = [from_plain(NewNetwork, network) for network in json.loads(data)]
            return [_with_files(network, files) for network in networks]
        except (ValueError, IndexError) as error:
            raise InvalidResponseError(f"the networks are invalid: {error}") from error
    except BaseException:
        for file in files:
            os.close(file)
        raise


def _run(arguments: Sequence[str], files: list[int]) -> bytes:
    """Runs the program, and returns its output. Adds the files that it sends to ``files``."""
    near, far = socket.socketpair()
    # A pipe for the messages could fill while this function waits for the networks.
    with near, tempfile.TemporaryFile() as log:
        try:
            process = subprocess.Popen(
                arguments, stdin=subprocess.DEVNULL, stdout=far.fileno(), stderr=log
            )
        except OSError as error:
            raise NetworkError(f"cannot start {arguments[0]}: {error}") from error
        finally:
            # The program has a copy. Without this, the read would not end.
            far.close()
        with process:
            data = _receive(near, files)
        log.seek(0)
        messages = log.read()
    if process.returncode != 0:
        raise NetworkError(messages.decode(errors="replace").strip())
    return data


def _with_files(network: NewNetwork, files: Sequence[int]) -> ChildNetwork:
    def file(passed: PassedFile) -> int:
        return files[passed.fd]

    return ChildNetwork(
        device=file(network.device),
        other_queues=[file(queue) for queue in network.other_queues or ()],
        mtu=network.mtu,
        address=network.address,
        rules=None if network.rules is None else file(network.rules),
        ports=network.ports or (),
    )


def _receive(connection: socket.socket, files: list[int]) -> bytes:
    """Reads until the end of the connection, and returns the data.

    Adds the attached files to ``files`` at once, so that the caller can close them also after an
    interruption, such as Ctrl-C.
    """
    data, size = b"", array.array("i").itemsize
    room = socket.CMSG_SPACE(_MAX_FILES * size)
    flags = getattr(socket, "MSG_CMSG_CLOEXEC", 0)
    while True:
        piece, messages, _, _ = connection.recvmsg(_PIECE_SIZE, room, flags)
        for level, kind, content in messages:
            if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                files.extend(array.array("i", content[: len(content) - len(content) % size]))
        if not piece:
            # Only Linux supports MSG_CMSG_CLOEXEC.
            for file in files:
                os.set_inheritable(file, False)
            return data
        data += piece
