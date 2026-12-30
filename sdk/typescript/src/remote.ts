/** TLS connections to `kiln expose` or a gateway on another host. */

import { readFile } from "node:fs/promises";
import { isIP, type Socket } from "node:net";
import { connect, createSecureContext, type SecureContext } from "node:tls";

import { KilnError, NotConnectedError } from "./errors.js";
import { parseRemoteAddress, type RemoteAddress } from "./remote-address.js";

/** The idle time after which the kernel looks whether the host is still there. */
const KEEPALIVE_MS = 60_000;

/** A token of RFC 6750. Any other character could change the request. */
const ACCESS_TOKEN = /^[A-Za-z0-9._~+/=-]+$/;

/**
 * The PEM files of a client on another host.
 *
 * https://github.com/konradasb/kiln/blob/main/docs/remote-access.md describes how to create them.
 */
export interface Credentials {
  /** The path of the client's certificate chain, starting with its own certificate. */
  certificate: string;
  /** The path of the private key of the client's certificate. */
  key: string;
  /**
   * The path of the certificates of the authorities that sign host certificates. The client trusts no
   * other authority, not even the ones that Node.js trusts by default.
   */
  hostAuthority: string;
}

/** The credentials of a client for a gateway that identifies its clients by access tokens. */
export interface TokenCredentials {
  /**
   * The access token, which the client sends as a bearer token (RFC 6750). White space at both ends
   * is ignored, so the content of a file can be used unchanged.
   */
  token: string;
  /**
   * The path of the certificates of the authorities that sign the certificate of the gateway. The
   * client then trusts no other authority. Without this path, the client trusts the authorities that
   * Node.js trusts by default.
   */
  hostAuthority?: string;
}

/** A `kiln expose` or a gateway on another host. */
export interface RemoteHost {
  address: RemoteAddress;
  /** The headers of each request. They can contain an access token for this host. */
  headers: Record<string, string>;
  context: SecureContext;
}

/** Reads the credentials for a host. */
export async function readRemoteHost(
  text: string,
  credentials: Credentials | TokenCredentials,
): Promise<RemoteHost> {
  const address = parseRemoteAddress(text);
  const headers: Record<string, string> = { Host: address.hostHeader };
  if ("token" in credentials) {
    headers.Authorization = `Bearer ${checkToken(credentials.token)}`;
  }
  try {
    const context = createSecureContext({
      ...(await readFiles(credentials)),
      minVersion: "TLSv1.3",
    });
    return { address, headers, context };
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    throw new KilnError(`cannot use the credentials: ${reason}`, { cause: error });
  }
}

/** Returns the token without white space at its ends. */
function checkToken(content: string): string {
  const token = content.trim();
  if (!ACCESS_TOKEN.test(token)) {
    // The error must not contain the token.
    throw new RangeError(
      "the access token is empty or contains a character that is not allowed in a token",
    );
  }
  return token;
}

/** Reads the PEM files of the credentials. */
async function readFiles(
  credentials: Credentials | TokenCredentials,
): Promise<{ cert?: Buffer; key?: Buffer; ca?: Buffer }> {
  if ("token" in credentials) {
    const { hostAuthority } = credentials;
    return hostAuthority === undefined ? {} : { ca: await readAuthority(hostAuthority) };
  }
  const [cert, key, ca] = await Promise.all([
    readFile(credentials.certificate),
    readFile(credentials.key),
    readAuthority(credentials.hostAuthority),
  ]);
  return { cert, key, ca };
}

async function readAuthority(path: string): Promise<Buffer> {
  const authority = await readFile(path);
  if (!authority.includes("-----BEGIN CERTIFICATE-----")) {
    throw new Error(`${path} contains no certificate`);
  }
  return authority;
}

/**
 * Opens a connection, and verifies the certificate of the host.
 *
 * The host verifies the certificate of this client after that. A client that it refuses learns that
 * from its first read, as TLS 1.3 specifies.
 */
export function connectToHost(remote: RemoteHost, signal?: AbortSignal): Promise<Socket> {
  const { address, context: secureContext } = remote;
  const { host, port } = address;
  return new Promise((resolve, reject) => {
    signal?.throwIfAborted();
    const socket = connect({
      host,
      port,
      // Node.js does not send the name of the host by itself. TLS allows no IP address here.
      ...(isIP(host) ? {} : { servername: host }),
      secureContext,
      ALPNProtocols: ["http/1.1"],
      minVersion: "TLSv1.3",
      // Otherwise `NODE_TLS_REJECT_UNAUTHORIZED` in the environment determines this.
      rejectUnauthorized: true,
    });
    // The reason can be null, for which the socket would only close, without an error.
    const abort = () => socket.destroy(signal?.reason || new Error("the operation was aborted"));
    const fail = (error: Error) => {
      signal?.removeEventListener("abort", abort);
      reject(
        signal?.aborted
          ? signal.reason
          : new NotConnectedError(`cannot connect to ${host} at port ${port}: ${error.message}`, {
              cause: error,
            }),
      );
    };
    signal?.addEventListener("abort", abort, { once: true });
    socket.once("error", fail);
    socket.once("secureConnect", () => {
      signal?.removeEventListener("abort", abort);
      socket.off("error", fail);
      socket.setNoDelay(true);
      socket.setKeepAlive(true, KEEPALIVE_MS);
      resolve(socket);
    });
  });
}
