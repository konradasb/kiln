"""The address of a remote API, which is a host with a port or a URL."""

import re
from dataclasses import dataclass

_SCHEME = "https://"
"""The start of a URL.

There is no other scheme, because an access token must not cross a network without TLS.
"""

_DEFAULT_PORT = 443

_BASE_PATH = re.compile("(/[A-Za-z0-9._~-]+)*")
"""The path of a URL, without the slash at its end.

It has only characters with the same meaning for every server, so none of them is encoded.
"""


@dataclass(frozen=True)
class RemoteAddress:
    """The address of a remote API.

    ``kiln expose`` serves one VM at a host and a port. A gateway serves many VMs at one host, and
    distinguishes them by the path before that of the API.
    """

    host: str
    """The name or the IP address of the host, without brackets."""

    port: int

    host_header: str
    """The value of the header ``Host``, without the default port."""

    base_path: str
    """The path before that of the API, which is empty or starts with a slash."""

    def __str__(self) -> str:
        """Returns the host and the port."""
        host = f"[{self.host}]" if ":" in self.host else self.host
        return f"{host}:{self.port}"


def parse_remote_address(address: str) -> RemoteAddress:
    """Parses an address such as ``10.0.0.2:7443`` or ``https://gateway.example/team``."""
    if any(char in address for char in "@?#"):
        # The address could contain a secret, so the error does not repeat it.
        raise ValueError(
            "the address of a remote VM must not contain a user name, a query or a fragment"
        )
    invalid = ValueError(
        f"{address!r} is neither an address such as '10.0.0.2:7443' "
        "nor a URL such as 'https://gateway.example/team'"
    )
    host_and_port, path = address, ""
    if address.startswith(_SCHEME):
        host_and_port, slash, path = address.removeprefix(_SCHEME).partition("/")
        path = (slash + path).removesuffix("/")
        if ":" not in host_and_port.rpartition("]")[2]:
            host_and_port += f":{_DEFAULT_PORT}"
    if not _BASE_PATH.fullmatch(path) or not {".", ".."}.isdisjoint(path.split("/")):
        raise invalid
    host, _, port = host_and_port.rpartition(":")
    header = host if port == str(_DEFAULT_PORT) else host_and_port
    if host.startswith("[") and host.endswith("]"):
        host = host[1:-1]
    elif ":" in host:
        # Without brackets, the last part of an IPv6 address would be taken for the port.
        raise invalid
    if not re.fullmatch("[!-.0-~]+", host):
        raise invalid
    if not (port.isascii() and port.isdigit() and int(port) < 1 << 16):
        raise invalid
    return RemoteAddress(host, int(port), header, path)
