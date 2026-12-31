"""The numbers of signals in a Linux guest, which differ from those of macOS."""

import signal

_LAST_NUMBER = 31

_NUMBERS = {
    "SIGBUS": 7,
    "SIGUSR1": 10,
    "SIGUSR2": 12,
    "SIGCHLD": 17,
    "SIGCONT": 18,
    "SIGSTOP": 19,
    "SIGTSTP": 20,
    "SIGURG": 23,
    "SIGIO": 29,
    "SIGSYS": 31,
    "SIGEMT": 0,
    "SIGINFO": 0,
}
"""The numbers of the signals that have another one on macOS. Linux lacks those with zero."""


def linux_signal(number: int) -> int:
    """Returns the number of a signal in Linux.

    A number that is no member of ``signal.Signals`` is one in Linux already.
    """
    linux = int(number)
    if isinstance(number, signal.Signals):
        linux = _NUMBERS.get(number.name, linux)
    if not 1 <= linux <= _LAST_NUMBER:
        raise ValueError(f"the guest agent cannot send the signal {number!r}")
    return linux
