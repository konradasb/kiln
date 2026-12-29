"""Tests of tap devices with a simulated kernel."""

import errno
import os
import struct
import time
import unittest
from unittest import mock

from kiln import _tap

BUSY = OSError(errno.EBUSY, "in use")


class TapTest(unittest.TestCase):
    def test_a_device_in_use_is_awaited(self) -> None:
        results = [BUSY, BUSY, ([3], 1500)]
        with mock.patch.object(_tap, "_open_unused_tap", side_effect=results):
            self.assertEqual(_tap.open_tap("tap0", 1), ([3], 1500))
        started = time.monotonic()
        with (
            mock.patch.object(_tap, "_open_unused_tap", side_effect=BUSY),
            self.assertRaises(OSError) as caught,
        ):
            _tap.open_tap("tap0", 1)
        self.assertEqual(caught.exception.errno, errno.EBUSY)
        self.assertGreaterEqual(time.monotonic() - started, 0.1)

    def test_other_errors_are_reported_at_once(self) -> None:
        missing = OSError(errno.ENODEV, "missing")
        with (
            mock.patch.object(_tap, "_open_unused_tap", side_effect=missing) as attempts,
            self.assertRaises(OSError),
        ):
            _tap.open_tap("tap0", 1)
        attempts.assert_called_once()

    def test_a_device_is_not_shared_with_a_simultaneous_user(self) -> None:
        opened: list[int] = []

        def open_file() -> int:
            opened.append(os.open(os.devnull, os.O_RDWR))
            return opened[-1]

        # The device is unused before both attempts. After the first one, it has a third queue.
        queue_counts = [(256, 0), (256, 3), (256, 0), (256, 2)]
        interface = struct.pack("16si20x", b"tap0", 1400)
        with (
            mock.patch("sys.platform", "linux"),
            mock.patch("fcntl.ioctl", return_value=interface),
            mock.patch.object(_tap, "_open_tun", side_effect=open_file),
            mock.patch.object(_tap, "_queues_of", side_effect=queue_counts),
            mock.patch.object(os, "close", side_effect=os.close) as close,
        ):
            files, mtu = _tap.open_tap("tap0", 2)
        for file in files:
            os.close(file)
        self.assertEqual((len(opened), files, mtu), (4, opened[2:], 1400))
        self.assertEqual([call.args[0] for call in close.call_args_list], opened[:2])
