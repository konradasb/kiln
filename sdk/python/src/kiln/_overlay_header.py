"""Recognizes the overlays of Kiln by their header, which docs/overlay-format.md describes."""

import os
import stat
from pathlib import Path

from .errors import KilnError

_SIZE = 4096
_SIGNATURE = b"KILN-OVL"
_MAX_STATE = 3
_RESERVED_FROM = {1: 56, 2: 72}
"""The offset of the reserved part of the header, by the version of the format."""


def check_overlay(path: str) -> None:
    """Raises an exception unless a file is an overlay of Kiln.

    The path comes from the process of the VM, and decides where this program creates a file to
    which that process can write.
    """
    hint = "specify the location of the new overlay"
    try:
        # Opening another kind of file can block or have an effect on a device.
        if not stat.S_ISREG(Path(path).stat().st_mode):
            raise KilnError(f"{path} is not a regular file; {hint}")
        file = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
        try:
            header = os.pread(file, _SIZE, 0)
        finally:
            os.close(file)
    except (OSError, ValueError) as error:
        raise KilnError(f"cannot read the overlay {path!r}: {error}; {hint}") from error
    if not _is_header(header):
        raise KilnError(f"{path} is not an overlay of a known version; {hint}")


def _is_header(header: bytes) -> bool:
    version, state = (int.from_bytes(header[start : start + 4], "little") for start in (8, 12))
    reserved = _RESERVED_FROM.get(version)
    return (
        len(header) == _SIZE
        and header.startswith(_SIGNATURE)
        and state <= _MAX_STATE
        and reserved is not None
        and not any(header[reserved:])
    )
