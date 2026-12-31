"""Tests of new networks with a fake program."""

import os
import signal
import sys
import unittest

import kiln

PROGRAM = """
import json, signal, socket, sys, tempfile
if sys.argv[1] in ("fail", "fail-with-log"):
    if sys.argv[1] == "fail-with-log":
        signal.alarm(5)
        sys.stderr.write("log\\n" * 100_000)
    sys.exit("error: no permission")
assert sys.argv[1:5] == ["network", "create", "--count", "2"], sys.argv
assert json.loads(sys.argv[5]) == {"id": "net0", "backend": "automatic", "queues": 2}, sys.argv
files = []
for position in range(4):
    files.append(tempfile.TemporaryFile(buffering=0))
    files[-1].write(str(position).encode())
first = {"device": {"fd": 0}, "other_queues": [{"fd": 1}], "mtu": 1500, "rules": {"fd": 2}}
second = {"device": {"fd": 3}, "mtu": 65520, "ports": ["8080:80"]}
line = json.dumps([{**first, "address": "10.1.2.3"}, second]).encode()
with socket.socket(fileno=1) as output:
    socket.send_fds(output, [line[:9]], [file.fileno() for file in files])
    output.sendall(line[9:])
"""

INTERRUPTING_PROGRAM = """
import os, signal, socket, time
with socket.socket(fileno=1) as output:
    socket.send_fds(output, [b"["], [0])
    # The buffer is smaller, so the caller has received the file afterwards.
    output.sendall(b" " * 1_000_000)
    os.kill(os.getppid(), signal.SIGUSR1)
    time.sleep(0.5)
"""

CARD = kiln.NetworkSpec(id="net0", backend=kiln.NetworkBackend.AUTOMATIC, queues=2)


class NetworkTest(unittest.TestCase):
    def test_networks_come_with_their_files(self) -> None:
        command = [sys.executable, "-c", PROGRAM]
        first, second = kiln.create_networks(CARD, 2, command=command)
        self.assertEqual((first.mtu, first.address), (1500, "10.1.2.3"))
        self.assertEqual((second.mtu, list(second.ports)), (65520, ["8080:80"]))
        files = [first.device, *first.other_queues, first.rules, second.device]
        for position, file in enumerate(files):
            assert file is not None
            self.assertFalse(os.get_inheritable(file))
            self.assertEqual(os.pread(file, 9, 0), str(position).encode())
        first.close()
        second.close()
        for file in files:
            assert file is not None
            with self.assertRaises(OSError):
                os.fstat(file)

    def test_an_interruption_closes_the_files(self) -> None:
        class Interruption(BaseException):
            pass

        def interrupt(*_: object) -> None:
            raise Interruption

        previous = signal.signal(signal.SIGUSR1, interrupt)
        self.addCleanup(signal.signal, signal.SIGUSR1, previous)
        open_files = os.listdir("/dev/fd")
        with self.assertRaises(Interruption):
            kiln.create_networks(CARD, command=[sys.executable, "-c", INTERRUPTING_PROGRAM])
        self.assertEqual(os.listdir("/dev/fd"), open_files)

    def test_a_failure_is_reported(self) -> None:
        for command, reason in [
            ([sys.executable, "-c", PROGRAM, "fail"], "no permission"),
            ([sys.executable, "-c", PROGRAM, "fail-with-log"], "no permission"),
            (["/nothing"], "cannot start /nothing"),
        ]:
            with self.assertRaisesRegex(kiln.NetworkError, reason):
                kiln.create_networks(CARD, command=command)


if __name__ == "__main__":
    unittest.main()
