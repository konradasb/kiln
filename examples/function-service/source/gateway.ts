/** The HTTP server that passes each request to an instance of its function. */

import { once } from "node:events";
import {
  createServer,
  type IncomingHttpHeaders,
  type IncomingMessage,
  request,
  type Server,
  type ServerResponse,
} from "node:http";
import type { Duplex } from "node:stream";
import { pipeline } from "node:stream/promises";

import { BusyError, type Instance, type InstancePool } from "./instance-pool.ts";

/** An instance that serves HTTP. */
export interface HttpInstance extends Instance {
  /** Opens a connection for one request. */
  connect(signal: AbortSignal): Promise<Duplex>;
}

/** The headers that apply to one connection only, and not to the message. */
const CONNECTION_HEADERS = new Set([
  "connection",
  "keep-alive",
  "proxy-authenticate",
  "proxy-authorization",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
]);

/**
 * Creates a server for these functions, which does not listen yet.
 *
 * A request to `/NAME/PATH` goes to the function `NAME`, which sees the path `/PATH`. After the time
 * limit, the instance is ended.
 */
export function createGateway(
  functionNames: ReadonlySet<string>,
  pool: InstancePool<HttpInstance>,
  requestLimitMs: number,
  reportError: (error: unknown) => void,
): Server {
  return createServer(async (incoming, response) => {
    const [, name = "", path = ""] = /^\/([^/?]+)(.*)$/.exec(incoming.url ?? "") ?? [];
    if (!functionNames.has(name)) {
      refuse(response, 404, "there is no such function");
      return;
    }
    const signal = AbortSignal.timeout(requestLimitMs);
    try {
      await pool.use(name, (instance) =>
        forward(instance, path.startsWith("/") ? path : `/${path}`, incoming, response, signal),
      );
    } catch (error) {
      if (error instanceof BusyError) {
        refuse(response, 503, error.message);
      } else if (signal.aborted) {
        refuse(response, 504, "the function did not respond in time");
      } else {
        // The error can contain paths of the host, so the client does not receive it.
        reportError(error);
        refuse(response, 502, "the function failed");
      }
    }
  });
}

/** Passes a request to an instance, and its response to the client. */
async function forward(
  instance: HttpInstance,
  path: string,
  incoming: IncomingMessage,
  response: ServerResponse,
  signal: AbortSignal,
): Promise<void> {
  const connection = await instance.connect(signal);
  const outgoing = request({
    createConnection: () => connection,
    method: incoming.method,
    path,
    headers: messageHeaders(incoming.headers),
    signal,
  });
  const respond = async () => {
    const [answer] = (await once(outgoing, "response")) as [IncomingMessage];
    response.writeHead(answer.statusCode ?? 502, messageHeaders(answer.headers));
    await pipeline(answer, response);
  };
  await Promise.all([pipeline(incoming, outgoing), respond()]);
}

function messageHeaders(headers: IncomingHttpHeaders): IncomingHttpHeaders {
  return Object.fromEntries(
    Object.entries(headers).filter(([name]) => !CONNECTION_HEADERS.has(name)),
  );
}

/** Responds with an error, or ends the connection if the response has already begun. */
function refuse(response: ServerResponse, status: number, message: string): void {
  if (response.headersSent) {
    response.destroy();
    return;
  }
  response.writeHead(status, { "Content-Type": "application/json" });
  response.end(`${JSON.stringify({ error: message })}\n`);
}
