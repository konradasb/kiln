import http.client
import json
import logging
import threading
import unittest
from io import BytesIO
from typing import Any

from fakes import Behaviour, FakeTemplate

from code_sandbox.limits import Limits
from code_sandbox.sandbox import Sandbox
from code_sandbox.service import Service

JSON = {"Content-Type": "application/json"}


def greet(stdout: BytesIO, stderr: BytesIO) -> int:
    stdout.write(b"hello\n")
    return 0


class ServiceTest(unittest.TestCase):
    def setUp(self) -> None:
        logging.disable()
        self.addCleanup(logging.disable, logging.NOTSET)

    def serve(self, behaviour: Behaviour = greet, *, runs: int = 1) -> None:
        sandbox = Sandbox(FakeTemplate(behaviour).clone, Limits(runs=runs))
        service = Service(("127.0.0.1", 0), sandbox)
        self.port = service.server_address[1]
        thread = threading.Thread(target=service.serve_forever, args=[0.01])
        thread.start()

        def stop() -> None:
            service.shutdown()
            thread.join()
            service.server_close()

        self.addCleanup(stop)

    def request(
        self, method: str, path: str, body: str | None = None, headers: dict[str, str] = JSON
    ) -> tuple[int, Any]:
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        self.addCleanup(connection.close)
        connection.request(method, path, body, headers)
        response = connection.getresponse()
        return response.status, json.loads(response.read())

    def test_a_run_returns_the_result(self) -> None:
        self.serve()
        program = json.dumps({"language": "python", "code": "print('hello')"})
        expected = {"outcome": "exited", "exit_code": 0, "stdout": "hello\n", "stderr": ""}
        self.assertEqual(self.request("POST", "/runs", program), (200, expected))

    def test_health(self) -> None:
        self.serve()
        self.assertEqual(self.request("GET", "/health"), (200, {"status": "ok"}))
        self.assertEqual(self.request("GET", "/other")[0], 404)

    def test_invalid_requests_are_refused(self) -> None:
        self.serve()
        for body in (
            "no JSON",
            "[" * 100_000,
            "[]",
            '{"language": "python"}',
            '{"language": "cobol", "code": ""}',
            '{"language": "shell", "code": 1}',
            '{"language": "shell", "code": "", "stdin": null}',
            '{"language": "shell", "code": "", "user": "root"}',
        ):
            with self.subTest(body=body[:50]):
                self.assertEqual(self.request("POST", "/runs", body)[0], 400)

    def test_requests_from_other_web_pages_and_large_ones_are_refused(self) -> None:
        self.serve()
        self.assertEqual(
            self.request("POST", "/runs", "{}", {"Content-Type": "text/plain"})[0], 415
        )
        self.assertEqual(
            self.request("POST", "/runs", None, {**JSON, "Content-Length": "9" * 9})[0], 413
        )
        self.assertEqual(self.request("POST", "/other", "{}")[0], 404)

    def test_an_error_of_the_host_does_not_reach_the_client(self) -> None:
        def fail(stdout: BytesIO, stderr: BytesIO) -> int:
            raise OSError("no space on /private/path")

        self.serve(fail)
        response = self.request("POST", "/runs", '{"language": "shell", "code": ""}')
        self.assertEqual(response, (500, {"error": "the sandbox failed"}))

    def test_a_busy_service_says_so(self) -> None:
        self.serve(runs=0)
        response = self.request("POST", "/runs", '{"language": "shell", "code": ""}')
        self.assertEqual(response[0], 503)
