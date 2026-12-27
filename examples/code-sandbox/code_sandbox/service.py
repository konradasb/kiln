"""The HTTP interface of the sandbox.

``POST /runs`` runs a program, and returns when it has ended. ``GET /health`` returns 200 as long as
the service accepts connections.
"""

import json
import logging
import subprocess
from dataclasses import asdict
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

import kiln

from .sandbox import INTERPRETERS, BusyError, Program, Result, Sandbox

_MAX_REQUEST_SIZE = 1 << 20
_log = logging.getLogger(__name__)


class RequestError(Exception):
    """A request that the service refuses."""

    def __init__(self, status: HTTPStatus, message: str) -> None:
        super().__init__(message)
        self.status = status


class Service(ThreadingHTTPServer):
    """An HTTP server, whose method ``server_close`` waits for the requests in progress."""

    # `server_close` does not wait for daemon threads.
    daemon_threads = False

    def __init__(self, address: tuple[str, int], sandbox: Sandbox) -> None:
        super().__init__(address, _Handler)
        self.sandbox = sandbox


class _Handler(BaseHTTPRequestHandler):
    """Handles one connection, which has one request."""

    server: Service
    # The time limit in seconds for each read from the client.
    timeout = 10

    def do_GET(self) -> None:
        if self.path == "/health":
            self._respond(HTTPStatus.OK, {"status": "ok"})
        else:
            self._respond(HTTPStatus.NOT_FOUND, {"error": "there is no such resource"})

    def do_POST(self) -> None:
        try:
            if self.path != "/runs":
                raise RequestError(HTTPStatus.NOT_FOUND, "there is no such resource")
            result = self._run(parse_program(self._read_document()))
        except RequestError as error:
            self._respond(error.status, {"error": str(error)})
        else:
            self._respond(HTTPStatus.OK, asdict(result))

    def log_message(self, format: str, *values: Any) -> None:  # noqa: A002
        _log.info("%s: %s", self.address_string(), format % values)

    def _run(self, program: Program) -> Result:
        try:
            return self.server.sandbox.run(program)
        except BusyError:
            message = "the maximum number of programs is running"
            raise RequestError(HTTPStatus.SERVICE_UNAVAILABLE, message) from None
        except (kiln.KilnError, OSError, subprocess.SubprocessError):
            # The error can contain paths of the host, so only the log has it.
            _log.exception("a run failed")
            message = "the sandbox failed"
            raise RequestError(HTTPStatus.INTERNAL_SERVER_ERROR, message) from None

    def _read_document(self) -> Any:
        # A web page of another origin cannot send this type without the permission of the service.
        if self.headers.get_content_type() != "application/json":
            raise RequestError(
                HTTPStatus.UNSUPPORTED_MEDIA_TYPE, "the content type is not application/json"
            )
        try:
            size = int(self.headers["Content-Length"] or "")
        except ValueError:
            raise RequestError(HTTPStatus.LENGTH_REQUIRED, "the size is missing") from None
        if not 0 <= size <= _MAX_REQUEST_SIZE:
            raise RequestError(HTTPStatus.REQUEST_ENTITY_TOO_LARGE, "the request is too large")
        try:
            return json.loads(self.rfile.read(size))
        # A deeply nested document exceeds the recursion limit.
        except (ValueError, RecursionError):
            raise RequestError(HTTPStatus.BAD_REQUEST, "the request is not valid JSON") from None

    def _respond(self, status: HTTPStatus, document: dict[str, Any]) -> None:
        content = json.dumps(document).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)


def parse_program(document: Any) -> Program:
    """Checks the document of a request, and returns its program."""
    match document:
        case {"language": str(language), "code": str(code)} if language in INTERPRETERS:
            stdin = document.get("stdin", "")
            if isinstance(stdin, str) and document.keys() <= {"language", "code", "stdin"}:
                return Program(language=language, code=code, stdin=stdin)
    languages = " or ".join(INTERPRETERS)
    raise RequestError(
        HTTPStatus.BAD_REQUEST,
        f"the request needs a `language`, {languages}, and the texts `code` and optionally `stdin`",
    )
