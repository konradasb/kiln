"""The limits for a program, and for the whole service."""

from dataclasses import dataclass


@dataclass(frozen=True, kw_only=True)
class Limits:
    """The limits for each program, and for the whole service."""

    memory_mib: int = 256
    """The memory of each VM in MiB, which the guest kernel and the program share."""

    seconds: float = 10
    """The time limit for a program."""

    output_bytes: int = 64 << 10
    """The maximum size of the standard output and the standard error together."""

    runs: int = 4
    """The number of programs that can run at the same time."""
