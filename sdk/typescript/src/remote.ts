/** TLS connections to `kiln expose` on another host. */

import { readFile } from "node:fs/promises";
import type { Socket } from "node:net";
import { connect, createSecureContext, type SecureContext } from "node:tls";

import { KilnError, NotConnectedError } from "./errors.js";

/** The idle time after which the kernel looks whether the host is still there. */
const KEEPALIVE_MS = 60_000;

const MAX_PORT = 65_535;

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

/** A `kiln expose` on another host. */
export interface RemoteHost {
  /** The host and the port, as the user wrote them. */
  address: string;
  /** The host, as a name or an IP address. */
  host: string;
  port: number;
  context: SecureContext;
}

/** Reads the credentials for a host. */
export async function readRemoteHost(
  address: string,
  credentials: Credentials,
): Promise<RemoteHost> {
  // Without brackets, the last part of an IPv6 address would be taken for the port.
  const [, bracketed, plain, port] = /^(?:\[([^\]]+)\]|([^:]+)):([0-9]+)$/.exec(address) ?? [];
  const host = bracketed ?? plain;
  if (host === undefined || Number(port) > MAX_PORT) {
    throw new RangeError(`${JSON.stringify(address)} is not an address such as 10.0.0.2:7443`);
  }
  try {
    const [cert, key, ca] = await Promise.all([
      readFile(credentials.certificate),
      readFile(credentials.key),
      readFile(credentials.hostAuthority),
    ]);
    if (!ca.includes("-----BEGIN CERTIFICATE-----")) {
      throw new Error(`${credentials.hostAuthority} contains no certificate`);
    }
    const context = createSecureContext({ cert, key, ca, minVersion: "TLSv1.3" });
    return { address, host, port: Number(port), context };
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    throw new KilnError(`cannot use the credentials: ${reason}`, { cause: error });
  }
}

/**
 * Opens a connection, and verifies the certificate of the host.
 *
 * The host verifies the certificate of this client after that. A client that it refuses learns that
 * from its first read, as TLS 1.3 specifies.
 */
export function connectToHost(remote: RemoteHost, signal?: AbortSignal): Promise<Socket> {
  const { address, host, port, context: secureContext } = remote;
  return new Promise((resolve, reject) => {
    signal?.throwIfAborted();
    const socket = connect({
      host,
      port,
      secureContext,
      ALPNProtocols: ["http/1.1"],
      minVersion: "TLSv1.3",
    });
    const abort = () => socket.destroy(signal?.reason);
    const fail = (error: Error) => {
      signal?.removeEventListener("abort", abort);
      reject(
        signal?.aborted
          ? signal.reason
          : new NotConnectedError(`cannot connect to ${address}: ${error.message}`, {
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
