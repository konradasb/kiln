/** Certificates, and servers that use them, for tests with a remote VM. */

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { readFile } from "node:fs/promises";
import type { Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { TestContext } from "node:test";
import { createServer, type TlsOptions } from "node:tls";
import { promisify } from "node:util";

import type { Credentials } from "../src/index.js";

const CREATE_CERTIFICATES = `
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
echo "subjectAltName=IP:127.0.0.1,DNS:localhost" >extensions
authority ours
authority other
sign host ours 1
sign client ours 2
sign stranger other 3
`;

let certificates = "";

/** Creates the certificates of all tests in a file. */
export async function createCertificates(): Promise<void> {
  certificates = mkdtempSync(join(tmpdir(), "kiln"));
  await promisify(execFile)("sh", ["-c", CREATE_CERTIFICATES], { cwd: certificates });
}

export function removeCertificates(): void {
  rmSync(certificates, { recursive: true });
}

/** Returns the credentials of a client, and the authority that it trusts. */
export function credentials(name = "client", trusted = "ours"): Credentials {
  return {
    certificate: join(certificates, `${name}.pem`),
    key: join(certificates, `${name}.key`),
    hostAuthority: join(certificates, `${trusted}.pem`),
  };
}

/** Starts a host that requires a certificate, and returns its address. */
export async function serveRemotely(
  t: TestContext,
  handle: (connection: Socket) => unknown,
): Promise<string> {
  const ca = await readFile(join(certificates, "ours.pem"));
  return serveEncrypted(t, handle, { ca, requestCert: true, rejectUnauthorized: true });
}

/** Starts a host that accepts clients without a certificate, and returns its address. */
export function serveAsGateway(
  t: TestContext,
  handle: (connection: Socket) => unknown,
): Promise<string> {
  return serveEncrypted(t, handle, {});
}

async function serveEncrypted(
  t: TestContext,
  handle: (connection: Socket) => unknown,
  options: TlsOptions,
): Promise<string> {
  const failures: unknown[] = [];
  const connections = new Set<Socket>();
  const [cert, key] = await Promise.all(
    ["host.pem", "host.key"].map((name) => readFile(join(certificates, name))),
  );
  const server = createServer({ ...options, cert, key, noDelay: true }, (connection) => {
    connections.add(connection);
    connection.on("error", () => {});
    Promise.resolve(handle(connection)).catch((error) => failures.push(error));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.close();
    for (const connection of connections) {
      connection.destroy();
    }
    assert.deepEqual(failures, []);
  });
  const address = server.address();
  assert.ok(address !== null && typeof address === "object");
  return `127.0.0.1:${address.port}`;
}
