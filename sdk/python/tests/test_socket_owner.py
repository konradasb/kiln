"""Tests of the check of the process at a socket."""

import errno
import os
import socket
import unittest
from unittest import mock

from fakes import FakeTest

import kiln
from kiln import _socket_owner
from kiln._socket_owner import SocketOwner


def nobody(_: int) -> bool:
    """Trusts no user, so that the files of a test belong to another one."""
    return False


class SocketOwnerTest(FakeTest):
    def test_links_of_other_users_are_not_followed(self) -> None:
        # The path of the directory can contain links of root.
        files = self.directory.resolve()
        inner = files / "inner"
        inner.mkdir()
        path = inner / "socket"
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.bind(str(path))
        (files / "to-socket").symlink_to("inner/socket")
        (files / "to-directory").symlink_to(inner)
        (files / "endless").symlink_to("endless")

        for usable in (str(path), f"{inner}/../inner/./socket"):
            SocketOwner.with_trusted(usable, nobody)
        for name in ("to-socket", "to-directory/socket"):
            with self.subTest(name), self.assertRaisesRegex(PermissionError, "symbolic link"):
                SocketOwner.with_trusted(f"{files}/{name}", nobody)
            SocketOwner.of(f"{files}/{name}")
        for name, code in (("endless", errno.ELOOP), ("missing", errno.ENOENT)):
            with self.subTest(name), self.assertRaises(OSError) as raised:
                SocketOwner.of(f"{files}/{name}")
            self.assertEqual(raised.exception.errno, code)

    def test_the_process_has_the_user_of_the_socket(self) -> None:
        path = os.path.realpath(self.serve(lambda _: None))
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.connect(path)
            SocketOwner(None).check(connection)
            SocketOwner.with_trusted(path, nobody).check(connection)
            with self.assertRaisesRegex(PermissionError, "the user of the process"):
                SocketOwner(os.geteuid() + 1).check(connection)

    def test_a_client_checks_the_path_and_the_process(self) -> None:
        path = os.path.realpath(self.serve(self.kiln_answering(lambda _: (200, {"vms": []}))))
        link = self.directory.resolve() / "link"
        link.symlink_to(path)
        for each in (path, link):
            self.assertEqual(kiln.Client(each).vms(), [])
        # The files belong to another user than the client.
        with mock.patch.object(os, "geteuid", return_value=os.geteuid() + 1):
            self.assertEqual(kiln.Client(path).vms(), [])
            with self.assertRaisesRegex(kiln.NotConnectedError, "symbolic link") as raised:
                kiln.Client(link).vms()
            self.assertIsInstance(raised.exception.__cause__, PermissionError)
            # The client closes the connection without a request.
            path = os.path.realpath(self.serve(lambda _: None))
            with (
                mock.patch.object(_socket_owner, "_user_of_peer", return_value=0),
                self.assertRaisesRegex(kiln.NotConnectedError, "the user of the process is 0"),
            ):
                kiln.Client(path).vms()


if __name__ == "__main__":
    unittest.main()
