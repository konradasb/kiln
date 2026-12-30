"""Opens the files with which the host kernel serves a network card."""

import dataclasses
import os
import re
from collections.abc import Callable

from . import _models as models
from ._connection import MAX_PASSED_FILES

_VHOST_NET = "/dev/vhost-net"


def open_vhost(card: models.NetworkSpec) -> list[int]:
    """Returns a file for each queue pair of a card, or none if the card does not have ``vhost``."""
    count = (card.queues or 1) if card.vhost else 0
    # The number can come from the process of a VM, and must not use up the files of this program.
    if count > MAX_PASSED_FILES:
        raise ValueError(f"{count} queue pairs have more files than a request")
    opened: list[int] = []
    try:
        for _ in range(count):
            opened.append(os.open(_VHOST_NET, os.O_RDWR | os.O_CLOEXEC))
    except OSError:
        for file in opened:
            os.close(file)
        raise
    return opened


def without_unaccepted_vhost(vm: models.Vm, version: Callable[[], models.Version]) -> models.Vm:
    """Returns the parent of a fork without ``vhost`` if its process refuses the files.

    This is the case for Kiln 1.0. Kiln then serves the cards of the children itself. ``version`` is
    called only if a card has ``vhost``.
    """
    cards = vm.spec.networks
    if not any(card.vhost for card in cards) or _accepts_files(version().api):
        return vm
    cards = [dataclasses.replace(card, vhost=False) for card in cards]
    return dataclasses.replace(vm, spec=dataclasses.replace(vm.spec, networks=cards))


def _accepts_files(api: str) -> bool:
    """Returns whether the API has the files of vhost-net, which are new in version 1.4."""
    minor = re.fullmatch(r"1\.(\d+)", api)
    return minor is not None and int(minor[1]) >= 4
