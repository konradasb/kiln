import contextlib
import socket
import threading
from collections.abc import Callable

from encrypted import EncryptedTest

import kiln

ACCEPTED = b"HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln-debugger\r\n\r\n"

ATTACHED = {
    "type": "https://x/errors.md#kiln-e0315",
    "title": "A debugger is attached to the VM",
    "status": 409,
    "code": "KILN-E0315",
    "detail": "The VM `web` has a debugger.",
    "fix": "Detach it.",
}


class DebuggerTest(EncryptedTest):
    def clients(self, handle: Callable[[socket.socket], None]) -> dict[str, kiln.Client]:
        """Returns a client of a VM on this host, and one of a VM behind a gateway."""
        credentials = kiln.TokenCredentials(
            token="token-1", host_authority=self.certificates / "ours.pem"
        )
        return {
            "socket": kiln.Client(self.serve(handle), timeout=10),
            "gateway": kiln.Client.remote(self.gateway(handle), credentials, timeout=10),
        }

    def accept(self, connection: socket.socket, response: bytes) -> None:
        """Reads the request for a debugger, and sends this response."""
        request = b""
        while not request.endswith(b"\r\n\r\n"):
            request += connection.recv(1)
        self.assertTrue(request.startswith(b"GET /v1/vms/web/debugger HTTP/1.1\r\n"), request)
        self.assertIn(b"\r\nUpgrade: kiln-debugger\r\n", request)
        connection.sendall(response)

    def test_a_debugger_exchanges_packets(self) -> None:
        def handle(connection: socket.socket) -> None:
            # The first byte of the protocol arrives together with the response.
            self.accept(connection, ACCEPTED + b"+")
            connection.sendall(connection.recv(5))

        for name, client in self.clients(handle).items():
            with self.subTest(name), client.debugger("web") as debugger:
                # The timeout of the client no longer applies.
                self.assertIsNone(debugger.gettimeout())
                debugger.settimeout(10)
                debugger.sendall(b"$?#3f")
                # The VM ends the connection after its reply.
                output = b""
                while content := debugger.recv(100):
                    output += content
                self.assertEqual(output, b"+$?#3f")

    def test_a_closed_debugger_detaches(self) -> None:
        ended = threading.Event()

        def handle(connection: socket.socket) -> None:
            self.accept(connection, ACCEPTED)
            # TLS can report the end as a reset.
            with contextlib.suppress(ConnectionResetError):
                self.assertEqual(connection.recv(1), b"")
            ended.set()

        for name, client in self.clients(handle).items():
            with self.subTest(name):
                ended.clear()
                debugger = client.debugger("web")
                self.assertFalse(ended.wait(0.05))
                debugger.close()
                self.assertTrue(ended.wait(10))

    def test_a_second_debugger_is_refused(self) -> None:
        for name, client in self.clients(self.kiln_answering(lambda _: (409, ATTACHED))).items():
            with self.subTest(name), self.assertRaises(kiln.ProblemError) as raised:
                client.debugger("web")
            self.assertEqual(raised.exception.code, kiln.ErrorCode.DEBUGGER_ATTACHED)

    def test_a_response_without_an_upgrade_is_invalid(self) -> None:
        for name, client in self.clients(self.kiln_answering(lambda _: (200, {}))).items():
            with self.subTest(name), self.assertRaises(kiln.InvalidResponseError):
                client.debugger("web")
