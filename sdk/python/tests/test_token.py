import contextlib
import socket
from collections.abc import Callable

from encrypted import EncryptedTest
from fakes import Answer, Request, vm_document

import kiln
from kiln._remote_address import RemoteAddress, parse_remote_address

TOKEN = "hidden-1.a/b=="


class TokenTest(EncryptedTest):
    def client(self, address: str, token: str = TOKEN, path: str = "/team/") -> kiln.Client:
        credentials = kiln.TokenCredentials(
            token=token + "\n", host_authority=self.certificates / "ours.pem"
        )
        return kiln.Client.remote(f"https://{address}{path}", credentials, timeout=10)

    def gateway_client(
        self, respond: Callable[[Request], Answer], token: str = TOKEN
    ) -> kiln.Client:
        """Returns a client of a gateway that requires the token."""

        def verify(request: Request) -> Answer:
            authorization = request.headers["Authorization"]
            if authorization != f"Bearer {TOKEN}":
                # A careless server repeats the token.
                return 401, authorization.encode()
            return respond(request)

        return self.client(self.gateway(self.kiln_answering(verify)), token)

    def test_a_gateway_receives_the_token_and_the_path(self) -> None:
        address = self.gateway(self.kiln_answering(lambda _: (200, vm_document())))
        client = self.client(address).with_trace_context(f"00-{'1' * 32}-{'2' * 16}-01")
        self.assertEqual(client.pause("web").name, "web")
        (request,) = self.requests
        self.assertEqual(request.line, "POST /team/v1/vms/web/pause")
        self.assertEqual(request.headers["Host"], address)
        self.assertEqual(request.headers["Authorization"], f"Bearer {TOKEN}")
        self.assertIn("traceparent", request.headers)

    def test_a_certificate_and_a_path_are_possible(self) -> None:
        address = self.host(self.kiln_answering(lambda _: (200, {"vms": []})))
        client = kiln.Client.remote(f"https://{address}/team", self.credentials(), timeout=10)
        self.assertEqual(client.vms(), [])
        (request,) = self.requests
        self.assertEqual(request.line, "GET /team/v1/vms")
        self.assertNotIn("Authorization", request.headers)

    def test_responses_of_a_gateway_are_understood(self) -> None:
        chunked = b"HTTP/1.1 200 X\r\nTransfer-Encoding: chunked\r\n\r\n"
        answers: list[Answer] = [
            chunked + b'5\r\n{"vms\r\n5\r\n":[]}\r\n0\r\n\r\n',
            b"HTTP/1.1 307 X\r\nLocation: /team/v1/vms\r\nContent-Length: 0\r\n\r\n",
            (502, b"<html>"),
            (502, {"message": "no VM"}),
        ]
        client = self.gateway_client(lambda _: answers.pop(0))
        self.assertEqual(client.vms(), [])
        for status in (307, 502, 502):
            with self.assertRaisesRegex(kiln.InvalidResponseError, f"status {status}"):
                client.vms()
        self.assertEqual(answers, [])

    def test_an_invalid_size_of_a_chunk_is_an_error(self) -> None:
        head = b"HTTP/1.1 200 X\r\nTransfer-Encoding: chunked\r\n\r\n"
        sizes = [b"-1", b"-5", b"F" * 17, b"x", b"0x1", b"1_0", b""]
        answers: list[Answer] = [head + size + b"\r\n{}" for size in sizes for _ in range(3)]
        client = self.gateway_client(lambda _: answers.pop(0))
        for size in sizes:
            for request in (client.vms, client.metrics, lambda: list(client.events("web"))):
                with self.subTest(size=size), self.assertRaises(kiln.InvalidResponseError):
                    request()
        self.assertEqual(answers, [])

    def test_upgraded_connections_carry_the_token(self) -> None:
        def handle(connection: socket.socket) -> None:
            head = b""
            while not head.endswith(b"\r\n\r\n"):
                head += connection.recv(1)
            line, *fields = head.decode().split("\r\n")
            self.assertIn(f"Authorization: Bearer {TOKEN}", fields)
            self.assertTrue(line.startswith("GET /team/v1/vms/web/"), line)
            connection.sendall(b"HTTP/1.1 101 X\r\nConnection: upgrade\r\n\r\n")
            if "/vsock" in line:
                self.assertEqual(connection.recv(100), b"connect 80\n")
                connection.sendall(b"connected\n")
            connection.sendall(connection.recv(100))
            with contextlib.suppress(OSError):
                connection.recv(1)

        client = self.client(self.gateway(handle))
        for connect in (client.console, client.debugger):
            with connect("web") as connection:
                connection.settimeout(10)
                connection.sendall(b"hello")
                self.assertEqual(connection.recv(100), b"hello")
        with client.connect_to_guest("web", 80, timeout=10) as program:
            program.sendall(b"hello")
            self.assertEqual(program.recv(100), b"hello")

    def test_a_refused_token_is_not_repeated(self) -> None:
        client = self.gateway_client(lambda _: self.fail("accepted"), token="hidden-2")
        requests: list[Callable[[], object]] = [client.vms, lambda: client.console("web")]
        for request in requests:
            with self.assertRaises(kiln.AccessDeniedError) as caught:
                request()
            self.assertNotIn("hidden", str(caught.exception))
        shown = repr(kiln.TokenCredentials(token="hidden-2")) + repr(client) + repr(client._target)
        self.assertNotIn("hidden", shown)

    def test_only_a_verified_host_receives_the_token(self) -> None:
        address = self.gateway(self.kiln_answering(lambda _: (200, {"vms": []})))
        for authority in (self.certificates / "other.pem", None):
            credentials = kiln.TokenCredentials(token=TOKEN, host_authority=authority)
            with self.assertRaisesRegex(kiln.NotConnectedError, "certificate"):
                kiln.Client.remote(address, credentials, timeout=10).vms()
        self.assertEqual(self.requests, [])

    def test_an_invalid_token_is_refused(self) -> None:
        for token in ["", "\n", "hidden b", "hidden\r\nHost: b", "hidden\u00e4"]:
            with self.assertRaises(ValueError, msg=token) as caught:
                kiln.Client.remote("a.b:1", kiln.TokenCredentials(token=token))
            self.assertNotIn("hidden", str(caught.exception))
        credentials = kiln.TokenCredentials(token=TOKEN, host_authority="/nothing.pem")
        with self.assertRaisesRegex(kiln.KilnError, "nothing.pem"):
            kiln.Client.remote("a.b:1", credentials)

    def test_an_address_can_be_a_url(self) -> None:
        for text, address in {
            "10.0.0.2:7443": RemoteAddress("10.0.0.2", 7443, "10.0.0.2:7443", ""),
            "https://a.b": RemoteAddress("a.b", 443, "a.b", ""),
            "https://a.b:443/": RemoteAddress("a.b", 443, "a.b", ""),
            "https://a.b:8443/c": RemoteAddress("a.b", 8443, "a.b:8443", "/c"),
            "https://[::1]/c/d/": RemoteAddress("::1", 443, "[::1]", "/c/d"),
            "https://[::1]:1": RemoteAddress("::1", 1, "[::1]:1", ""),
        }.items():
            self.assertEqual(parse_remote_address(text), address, text)
        self.assertEqual(str(parse_remote_address("https://[::1]/c")), "[::1]:443")
        for text in [
            *("a.b:1/c", "https://", "https:///a", "https://a.b:/", "https://a.b//"),
            *("https://a.b/c//d", "https://a.b/c/../d", "https://a.b/.", "https://a.b/%2e%2e"),
            *("https://a.b/c d", "https://a.b/c\r\nd: e", "https://a.b/c\n", "https://a b/"),
            "http://127.0.0.1:80",
        ]:
            with self.assertRaises(ValueError, msg=text):
                parse_remote_address(text)

    def test_a_secret_in_an_address_is_not_repeated(self) -> None:
        for text in [
            *("https://user:hidden@a.b/", "user:hidden@a.b:443"),
            *("https://a.b/?token=hidden", "https://a.b/#hidden"),
        ]:
            with self.assertRaisesRegex(ValueError, "must not contain a user name") as caught:
                parse_remote_address(text)
            self.assertNotIn("hidden", str(caught.exception))
