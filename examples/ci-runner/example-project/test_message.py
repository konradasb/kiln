import unittest

from greeting.message import greet


class MessageTest(unittest.TestCase):
    def test_the_greeting_has_the_name(self) -> None:
        self.assertEqual(greet("CI"), "hello CI")
