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

/** The certificates have the extensions of those in the guide to remote access. */
const CREATE_CERTIFICATES = String.raw`set -e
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
sign host ours 1 extendedKeyUsage=serverAuth subjectAltName=IP:127.0.0.1,DNS:localhost
sign client ours 2 extendedKeyUsage=clientAuth
sign stranger other 3 extendedKeyUsage=clientAuth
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
