"""New overlays that several requests use at the same time.

:meth:`kiln.Client.add_disk` creates a missing overlay, and removes it if the VM refuses the disk.
Another thread can add a disk with the same overlay meanwhile. It finds the file, and its VM can
accept the disk, whose data would be lost with the file. The last request therefore removes the
overlay, and only if no VM has used it.
"""

import threading
from pathlib import Path
from typing import ClassVar


class OverlayUse:
    """The use of an overlay by one request, which begins before the file is opened."""

    _lock = threading.Lock()
    _uses: ClassVar["dict[str, list[OverlayUse]]"] = {}
    """The uses by all requests since the last time without one, by the absolute path."""

    def __init__(self, path: str) -> None:
        self._path = path
        self._is_over = False
        self.is_new = False
        """Whether this request has created the file."""
        self.is_used = False
        """Whether a VM uses the file, or may use it."""
        with self._lock:
            self._uses.setdefault(path, []).append(self)

    def end(self) -> None:
        """Removes the file if this was the last request, and no VM uses the new file.

        A VM writes to the file as soon as it accepts the disk, so a file with content belongs to a
        VM of another program.
        """
        # A request of another thread waits until the file is removed, and then creates another.
        with self._lock:
            self._is_over = True
            uses = self._uses[self._path]
            if not all(use._is_over for use in uses):
                return
            del self._uses[self._path]
            if any(use.is_new for use in uses) and not any(use.is_used for use in uses):
                path = Path(self._path)
                if path.exists() and path.stat().st_size == 0:
                    path.unlink(missing_ok=True)
