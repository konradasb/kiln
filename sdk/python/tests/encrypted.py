"""A test with certificates and servers that use them."""

import socket
import ssl
import subprocess
import tempfile
from collections.abc import Callable
from pathlib import Path

from fakes import FakeTest

import kiln

CREATE_CERTIFICATES = """
authority() {
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
        -subj "/CN=$1" -keyout $1.key -out $1.pem
}
sign() {
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
        -subj "/CN=$1" -keyout $1.key -out $1.csr
    openssl x509 -req -in $1.csr -CA $2.pem -CAkey $2.key -set_serial $3 -days 2 \
        -extfile extensions -out $1.pem
}
set -e
echo "subjectAltName=IP:127.0.0.1" >extensions
authority ours
authority other
sign host ours 1
sign client ours 2
sign stranger other 3
"""


class EncryptedTest(FakeTest):
    """A test whose fake processes are on another host."""

    certificates: Path

    @classmethod
    def setUpClass(cls) -> None:
        # All tests share the certificates.
        directory = tempfile.TemporaryDirectory(prefix="kiln")
        cls.addClassCleanup(directory.cleanup)
        cls.certificates = Path(directory.name)
        subprocess.run(
            ["sh", "-c", CREATE_CERTIFICATES], cwd=directory.name, check=True, capture_output=True
        )

    def credentials(self, name: str = "client", trusted: str = "ours") -> kiln.Credentials:
        return kiln.Credentials(
            certificate=self.certificates / f"{name}.pem",
            key=self.certificates / f"{name}.key",
            host_authority=self.certificates / f"{trusted}.pem",
        )

    def host(self, handle: Callable[[socket.socket], None]) -> str:
        """Returns the address of a host that calls this with each connection."""
        tls = self._server_context()
        tls.load_verify_locations(self.certificates / "ours.pem")
        tls.verify_mode = ssl.CERT_REQUIRED
        return self.serve_remotely(handle, tls)

    def gateway(self, handle: Callable[[socket.socket], None]) -> str:
        """Returns the address of a host that accepts clients without a certificate."""
        return self.serve_remotely(handle, self._server_context())

    def _server_context(self) -> ssl.SSLContext:
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(self.certificates / "host.pem", self.certificates / "host.key")
        return tls
