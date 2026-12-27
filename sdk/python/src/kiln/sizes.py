"""Sizes, which the API represents as text with a unit."""

import re

_UNITS = {"": 0, "K": 10, "M": 20, "G": 30, "T": 40}


def parse_size(text: str) -> int:
    """Returns the number of bytes in a size such as ``512MiB``."""
    match = re.fullmatch(r"([0-9]+) ?(?:([KMGT])i)?B", text)
    if match is None:
        raise ValueError(f"{text!r} is not a size such as 512MiB")
    number, unit = match.groups()
    return int(number) << _UNITS[unit or ""]


def format_size(size: int) -> str:
    """Returns a size as the API represents it, in the largest unit that divides it."""
    for unit, exponent in reversed(_UNITS.items()):
        if size and size % (1 << exponent) == 0:
            return f"{size >> exponent}{unit}iB" if unit else f"{size}B"
    return "0B"
