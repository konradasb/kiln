import threading
import unittest
from io import BytesIO

import kiln
from fakes import Behaviour, FakeTemplate

from code_sandbox.limits import Limits
from code_sandbox.sandbox import BusyError, Outcome, Program, Result, Sandbox

LIMITS = Limits(output_bytes=10, runs=1)
PROGRAM = Program(language="shell", code="echo hello")


class SandboxTest(unittest.TestCase):
    def run_with(self, behaviour: Behaviour) -> Result:
        """Runs a program that behaves like this, and checks that nothing of it remains."""
        template = FakeTemplate(behaviour)
        result = Sandbox(template.clone, LIMITS).run(PROGRAM)
        self.assertEqual(template.agent.code, b"echo hello")
        self.assertEqual(template.agent.max_output, LIMITS.output_bytes)
        self.assertTrue(template.agent.commands[0].is_closed)
        self.assertEqual((template.created, template.removed), (1, 1))
        return result

    def test_the_result_has_the_output_and_the_exit_code(self) -> None:
        def fail(stdout: BytesIO, stderr: BytesIO) -> int:
            stdout.write(b"out")
            stderr.write(b"\xff")
            return 3

        expected = Result(outcome=Outcome.EXITED, exit_code=3, stdout="out", stderr="\ufffd")
        self.assertEqual(self.run_with(fail), expected)

    def test_too_much_output_ends_the_program(self) -> None:
        def write_too_much(stdout: BytesIO, stderr: BytesIO) -> int:
            stdout.write(b"123456")
            stderr.write(b"1234")
            raise kiln.OutputTooLargeError

        result = self.run_with(write_too_much)
        self.assertEqual((result.outcome, result.exit_code), (Outcome.OUTPUT_LIMIT, None))
        self.assertEqual((result.stdout, result.stderr), ("123456", "1234"))

    def test_the_time_limit_keeps_the_output(self) -> None:
        def hang(stdout: BytesIO, stderr: BytesIO) -> int:
            stdout.write(b"begun")
            raise TimeoutError

        result = self.run_with(hang)
        self.assertEqual((result.outcome, result.stdout), (Outcome.TIME_LIMIT, "begun"))

    def test_a_broken_guest_is_a_result(self) -> None:
        def break_guest(stdout: BytesIO, stderr: BytesIO) -> int:
            raise kiln.AgentError("the connection ended")

        self.assertEqual(self.run_with(break_guest).outcome, Outcome.GUEST_FAILED)

    def test_surrogates_are_replaced(self) -> None:
        template = FakeTemplate(lambda _stdout, _stderr: 0)
        program = Program(language="shell", code="echo \ud800", stdin="\ud800")
        Sandbox(template.clone, LIMITS).run(program)
        self.assertEqual(template.agent.code, b"echo ?")

    def test_the_number_of_programs_is_limited(self) -> None:
        begun, may_end = threading.Event(), threading.Event()

        def wait(stdout: BytesIO, stderr: BytesIO) -> int:
            begun.set()
            may_end.wait(10)
            return 0

        template = FakeTemplate(wait)
        sandbox = Sandbox(template.clone, LIMITS)
        first = threading.Thread(target=sandbox.run, args=[PROGRAM])
        first.start()
        self.assertTrue(begun.wait(10))
        with self.assertRaises(BusyError):
            sandbox.run(PROGRAM)
        self.assertEqual(template.created, 1)
        may_end.set()
        first.join()
        sandbox.run(PROGRAM)
        self.assertEqual(template.removed, 2)
