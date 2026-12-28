"""Opens the files with which the host kernel serves a network card."""

import os

from . import _models as models

_VHOST_NET = "/dev/vhost-net"


def open_vhost(card: models.NetworkSpec) -> list[int]:
    """Returns a file for each queue pair of a card, or none if the card does not have ``vhost``."""
    opened: list[int] = []
    try:
        for _ in range((card.queues or 1) if card.vhost else 0):
            opened.append(os.open(_VHOST_NET, os.O_RDWR | os.O_CLOEXEC))
    except OSError:
        for file in opened:
            os.close(file)
        raise
    return opened
