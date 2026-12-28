/** The address of a remote API, which is a host with a port or a URL. */

/** The start of a URL. There is no other, as an access token must not cross a network without TLS. */
const SCHEME = "https://";

const DEFAULT_PORT = 443;

const MAX_PORT = 65_535;

/**
 * The path of a URL, without the slash at its end. It has only characters with the same meaning for
 * every server, so none of them is encoded.
 */
const BASE_PATH = /^(?:\/[A-Za-z0-9._~-]+)*$/;

/**
 * The address of a remote API.
 *
 * `kiln expose` serves one VM at a host and a port. A gateway serves many VMs at one host, and
 * distinguishes them by the path before that of the API.
 */
export interface RemoteAddress {
  /** The name or the IP address of the host, without brackets. */
  host: string;
  port: number;
  /** The value of the header `Host`, without the default port. */
  hostHeader: string;
  /** The path before that of the API, which is empty or starts with a slash. */
  basePath: string;
}

/** Parses an address such as `10.0.0.2:7443` or `https://gateway.example/team`. */
export function parseRemoteAddress(address: string): RemoteAddress {
  if (/[@?#]/.test(address)) {
    // The address could contain a secret, so the error does not repeat it.
    throw new RangeError(
      "the address of a remote VM must not contain a user name, a query or a fragment",
    );
  }
  let hostAndPort = address;
  let basePath = "";
  if (address.startsWith(SCHEME)) {
    const rest = address.slice(SCHEME.length);
    const end = rest.indexOf("/");
    hostAndPort = end < 0 ? rest : rest.slice(0, end);
    basePath = end < 0 ? "" : rest.slice(end).replace(/\/$/, "");
    if (!/:[^\]]*$/.test(hostAndPort)) {
      hostAndPort += `:${DEFAULT_PORT}`;
    }
  }
  // Without brackets, the last part of an IPv6 address would be taken for the port.
  const [, name, bracketed, plain, digits] =
    /^(\[([!-.0-Z^-~]+)\]|([!-.0-9;-~]+)):([0-9]+)$/.exec(hostAndPort) ?? [];
  const host = bracketed ?? plain;
  const port = Number(digits);
  const segments = basePath.split("/");
  if (
    name === undefined ||
    host === undefined ||
    port > MAX_PORT ||
    !BASE_PATH.test(basePath) ||
    segments.includes(".") ||
    segments.includes("..")
  ) {
    throw new RangeError(
      `${JSON.stringify(address)} is neither an address such as 10.0.0.2:7443 ` +
        "nor a URL such as https://gateway.example/team",
    );
  }
  return { host, port, hostHeader: port === DEFAULT_PORT ? name : hostAndPort, basePath };
}
