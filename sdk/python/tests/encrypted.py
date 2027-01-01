"""A test with certificates and servers that use them."""

import socket
import ssl
import subprocess
import tempfile
from collections.abc import Callable
from pathlib import Path

from fakes import FakeTest

import kiln

# The certificates have the extensions of those in the guide to remote access.
CREATE_CERTIFICATES = r"""set -e
create_key() {
    openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 \
        -pkeyopt ec_param_enc:named_curve -nodes -subj "/CN=$1" -keyout $1.key -out $1.csr
}
authority() {
    create_key $1
    printf '%s\n' basicConstraints=critical,CA:TRUE keyUsage=critical,keyCertSign \
        subjectKeyIdentifier=hash >$1.ext
    openssl x509 -req -sha256 -in $1.csr -signkey $1.key -days 2 -extfile $1.ext -out $1.pem
}
sign() {
    name=$1 authority=$2 serial=$3
    shift 3
    create_key $name
    printf '%s\n' basicConstraints=critical,CA:FALSE keyUsage=critical,digitalSignature \
        authorityKeyIdentifier=keyid "$@" >$name.ext
    openssl x509 -req -sha256 -in $name.csr -CA $authority.pem -CAkey $authority.key \
        -set_serial $serial -days 2 -extfile $name.ext -out $name.pem
    openssl verify -x509_strict -CAfile $authority.pem $name.pem
}
authority ours
authority other
sign host ours 1 extendedKeyUsage=serverAuth subjectAltName=IP:127.0.0.1
sign client ours 2 extendedKeyUsage=clientAuth
sign stranger other 3 extendedKeyUsage=clientAuth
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
