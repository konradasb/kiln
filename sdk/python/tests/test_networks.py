"""Tests of new networks with a fake program."""

import os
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
