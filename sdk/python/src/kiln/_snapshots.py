"""The files of a snapshot. The process of a VM cannot open files, so this program creates them."""

import contextlib
import json
import os
from collections.abc import Iterator, Sequence
from pathlib import Path

from ._models import CreateSnapshot, Incremental, PassedFile, Vm
from .errors import InvalidResponseError, KilnError

_MAX_LINE_SIZE = 1 << 20

_MAX_ID_SIZE = 200
"""The maximum length of the ID of a saved disk, in bytes."""


def disks_to_save(vm: Vm, *, with_disks: bool) -> list[str]:
    """Returns the IDs of the disks to include in a snapshot."""
    disks = [
        disk.id or ""
        for disk in vm.spec.disks
        if disk.temporary_overlay or (with_disks and disk.overlay)
    ]
    for disk in disks:
        if not is_usable_id(disk):
            raise InvalidResponseError(f"invalid disk ID {disk!r:.80}")
    return disks


def is_usable_id(disk: str) -> bool:
    """Returns whether a disk ID can be a part of a file name.

    It comes from the process of the VM, which a guest may have compromised, or from a stream.
    """
    try:
        size = len(disk.encode())
    except UnicodeEncodeError:
        return False
    return 1 <= size <= _MAX_ID_SIZE and "/" not in disk and "\0" not in disk


class NewSnapshot:
    """A new snapshot directory, which is removed unless it is kept."""

    def __init__(
        self, directory: "str | os.PathLike[str]", disks: Sequence[str], parent: str | None
    ) -> None:
        self._directory = Path(directory)
        self._paths: list[Path] = []
        self._is_kept = False
        self.files: list[int] = []
        """The files that are sent with the request."""
        self._directory.mkdir(mode=0o700)
        try:
            self.request = CreateSnapshot(
                state=self._create("state"), memory=self._create("memory")
            )
            """The request."""
            if parent is not None:
                changed_pages = self._create("changed-pages")
                self.request.incremental = Incremental(parent=parent, changed_pages=changed_pages)
            for disk in disks:
                self.request.disks[disk] = self._create(f"disk-{disk}")
            # This takes some milliseconds, during which the VM still runs, because the snapshot has
            # not been requested yet.
            _sync_directory(self._directory)
            _sync_directory(self._directory.absolute().parent)
        except BaseException:
            self.__exit__()
            raise

    def __enter__(self) -> "NewSnapshot":
        return self

    def __exit__(self, *_: object) -> None:
        for file in self.files:
            os.close(file)
        if not self._is_kept:
            for path in self._paths:
                path.unlink()
            self._directory.rmdir()

    def keep(self) -> None:
        """Keeps the directory."""
        self._is_kept = True

    def file(self, name: str) -> int:
        """Returns the descriptor of the file with this name."""
        return self.files[self._paths.index(self._directory / name)]

    def sync(self) -> None:
        """Synchronizes the content of the files to the disk."""
        for file in self.files:
            os.fsync(file)

    def _create(self, name: str) -> PassedFile:
        path = self._directory / name
        self.files.append(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
        self._paths.append(path)
        return PassedFile(fd=len(self.files) - 1)


@contextlib.contextmanager
def new_working_set(directory: "str | os.PathLike[str]") -> Iterator[int]:
    """Creates the file for a working set. It becomes visible only when it is complete."""
    path = Path(directory) / "working-set"
    unfinished = path.with_name("working-set.unfinished")
    # An interrupted attempt leaves its file behind. This attempt needs a new one, because the name
    # can also be a link.
    unfinished.unlink(missing_ok=True)
    file = os.open(unfinished, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        yield file
        os.fsync(file)
        if not _is_at(unfinished, file):
            raise KilnError(f"another program records a working set in {directory}")
        unfinished.rename(path)
    except BaseException:
        if _is_at(unfinished, file):
            unfinished.unlink()
        raise
    finally:
        os.close(file)


def _is_at(path: Path, file: int) -> bool:
    """Returns whether a path still leads to an open file, and not to that of another program."""
    try:
        return os.path.samestat(path.lstat(), os.fstat(file))
    except FileNotFoundError:
        return False


def read_id(directory: "str | os.PathLike[str]") -> str:
    """Returns the ID in the first line of a snapshot state, which is the same in all formats."""
    path = Path(directory) / "state"
    with path.open("rb") as file:
        line = file.readline(_MAX_LINE_SIZE)
    try:
        header = json.loads(line)
        if header["kiln_snapshot"] and isinstance(header["id"], str):
            return str(header["id"])
    except (ValueError, LookupError, TypeError, RecursionError):
        pass
    raise KilnError(f"{path} is not the state of a snapshot")


def _sync_directory(path: Path) -> None:
    directory = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)
