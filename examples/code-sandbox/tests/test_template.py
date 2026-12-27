import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from typing import Any, cast

import kiln

from code_sandbox.template import Template


class FakeClient:
    """Creates the files of a fork, like the SDK, and remembers the deleted VMs."""

    def __init__(self, error: Exception | None = None) -> None:
        self.error = error
        self.deleted: list[str] = []

    def fork(self, name: str, children: list[kiln.Child], **_: Any) -> SimpleNamespace:
        [child] = children
        if self.error is None:
            Path(child.socket).touch()
            Path(child.vsock or "").touch()
        client = SimpleNamespace(delete=self.deleted.append)
        return SimpleNamespace(children=[SimpleNamespace(error=self.error, client=client)])


class TemplateTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)

    def template(self, client: FakeClient) -> Template:
        return Template(cast(kiln.Client, client), self.directory, self.directory)

    def test_nothing_of_a_clone_remains_after_an_error(self) -> None:
        client = FakeClient()
        template = self.template(client)
        with self.assertRaises(ZeroDivisionError), template.clone():
            self.assertEqual(len(list(self.directory.iterdir())), 2)
            raise ZeroDivisionError
        with template.clone():
            pass
        self.assertEqual(client.deleted, ["run-1", "run-2"])
        self.assertEqual(list(self.directory.iterdir()), [])

    def test_a_clone_that_the_host_cannot_create_is_an_error(self) -> None:
        client = FakeClient(OSError("no memory"))
        with self.assertRaises(OSError), self.template(client).clone():
            self.fail("there is no clone")
        self.assertEqual(client.deleted, [])
