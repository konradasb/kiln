"""Tests of the event stream."""

import json
import socket
import time
import unittest

from fakes import NOT_FOUND, Answer, FakeTest, Request, event

import kiln

# The server already has the maximum number of event streams.
FULL: Answer = (
    503,
    {
        "code": "KILN-E0104",
        "title": "The host has no more resources",
        "detail": "No",
        "type": "https://example.org",
        "status": 503,
    },
)


class EventStreamTest(FakeTest):
    def answer_in_order(self, *answers: Answer) -> kiln.Client:
        """Returns a client of a process that gives each answer once. Then the VM is gone."""
        remaining = iter(answers)
        return self.kiln(lambda _: next(remaining, (404, NOT_FOUND)))

    def last_ids(self) -> list[str | None]:
        """Returns the number of the last event in each request."""
        return [request.headers.get("Last-Event-ID") for request in self.requests]

    def test_the_timeout_of_the_client_does_not_end_events(self) -> None:
        def report_late(connection: socket.socket) -> None:
            if b"Last-Event-ID" in connection.recv(4096):
                # The VM was deleted.
                connection.sendall(b"HTTP/1.1 404 X\r\n\r\n" + json.dumps(NOT_FOUND).encode())
                return
            connection.sendall(b"HTTP/1.1 200 X\r\nConnection: close\r\n\r\n")
            time.sleep(0.5)
            connection.sendall(event(1, "started"))

        client = kiln.Client(self.serve(report_late), timeout=0.2)
        self.assertEqual([event.id for event in client.events("web")], [1])

    def test_events_have_their_properties(self) -> None:
        lines = b": hello\n\nid: 5\n" + event(5, "new-kind")
        lines += event(6, "snapshot-progress", snapshot="a1", written="1GiB", size="4GiB")
        lines += event(7, "stopped", stop={"reason": "crashed"})
        client = self.answer_in_order((200, lines))
        first, progress, second = client.events("web", after=4)
        self.assertEqual(progress.type, kiln.EventType.SNAPSHOT_PROGRESS)
        parts = (progress.snapshot, progress.written, progress.size)
        self.assertEqual(parts, ("a1", "1GiB", "4GiB"))
        self.assertEqual((first.id, first.type, first.time.year), (5, "new-kind", 2026))
        self.assertEqual(second.type, kiln.EventType.STOPPED)
        self.assertEqual(second.stop, kiln.Stop(reason=kiln.StopReason.CRASHED))
        self.assertEqual(self.requests[0].headers["Last-Event-ID"], "4")

    def test_events_continue_after_the_last_one_on_another_connection(self) -> None:
        chunked = b"HTTP/1.1 200 X\r\nTransfer-Encoding: chunked\r\n\r\n100\r\n: hello\n"
        client = self.answer_in_order(
            (200, event(5, "started")),
            FULL,
            # The response of a gateway without a connection to the VM.
            (502, b"<html>"),
            b"",
            (200, event(6, "paused") + b'data: {"id":7,"ty'),
            chunked,
            (200, event(7, "resumed")),
        )
        self.assertEqual([received.id for received in client.events("web")], [5, 6, 7])
        self.assertEqual(self.last_ids(), [None, "5", "5", "5", "5", "6", "6", "7"])

    def test_events_end_with_the_process(self) -> None:
        path = self.directory / "ending"

        def respond(_: Request) -> Answer:
            path.unlink()
            return 200, event(1, "started")

        # The link disappears like the socket of a process. The socket itself stays for the cleanup.
        path.symlink_to(self.serve(self.kiln_answering(respond)))
        events = kiln.Client(path).events("web")
        self.assertEqual([received.id for received in events], [1])

    def test_a_full_server_is_asked_again_for_a_limited_time(self) -> None:
        client = self.answer_in_order(FULL, (200, event(1, "started")))
        self.assertEqual([received.id for received in client.events("web")], [1])

        self.requests.clear()
        with self.assertRaises(kiln.ProblemError) as raised:
            next(self.answer_in_order(*[FULL] * 5).events("web"))
        self.assertEqual(raised.exception.code, kiln.ErrorCode.HOST_EXHAUSTED)
        self.assertEqual(len(self.requests), 5)

        client = self.answer_in_order(FULL)
        with self.assertRaises(TimeoutError):
            next(client.events("web", timeout=0.05))
        client = self.answer_in_order(FULL)
        client.timeout = 0.05
        with self.assertRaises(TimeoutError):
            next(client.events("web"))

        # Another request with this code may have had an effect.
        self.requests.clear()
        with self.assertRaises(kiln.ProblemError):
            self.answer_in_order(FULL).start("web")
        self.assertEqual(len(self.requests), 1)

    def test_a_lasting_failure_ends_the_events(self) -> None:
        events = self.answer_in_order((200, event(1, "started")), *[FULL] * 5).events("web")
        self.assertEqual(next(events).id, 1)
        with self.assertRaises(kiln.ProblemError) as raised:
            next(events)
        self.assertEqual(raised.exception.code, kiln.ErrorCode.HOST_EXHAUSTED)

        self.requests.clear()
        events = self.answer_in_order((200, event(1, "started")), (401, b"")).events("web")
        next(events)
        with self.assertRaises(kiln.AccessDeniedError):
            next(events)
        self.assertEqual(len(self.requests), 2)

    def test_the_timeout_includes_the_pauses(self) -> None:
        events = self.answer_in_order((200, event(1, "started"))).events("web", timeout=0.05)
        next(events)
        with self.assertRaises(TimeoutError):
            next(events)


if __name__ == "__main__":
    unittest.main()
