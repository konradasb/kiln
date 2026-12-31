/** The errors of this package. */

import type { ErrorCode, Problem } from "./documents.js";

/** Any error of this package, except for wrong arguments and the reason of an aborted signal. */
export class KilnError extends Error {
  /** Names the error after its class. */
  constructor(message: string, options?: ErrorOptions) {
    super(message, options);
    this.name = new.target.name;
  }
}

/**
 * An error that Kiln has reported. Its code identifies the cause.
 *
 * ```ts
 * try {
 *   await client.start("web");
 * } catch (error) {
 *   if (!(error instanceof ProblemError && error.code === ErrorCode.VmNotFound)) throw error;
 * }
 * ```
 */
export class ProblemError extends KilnError {
  /** The details: the failed operation, the cause and the fix. */
  readonly problem: Problem;

  /** Makes the error for a problem. */
  constructor(problem: Problem, options?: ErrorOptions) {
    const fix = problem.fix ? ` (${problem.fix})` : "";
    super(`${problem.detail}${fix} [${problem.code}]`, options);
    this.problem = problem;
  }

  /** The stable error code. Newer versions of Kiln may have others. */
  get code(): ErrorCode {
    return this.problem.code as ErrorCode;
  }
}

/**
 * No process listens on the socket or the address: the VM does not exist yet or any more.
 *
 * A VM on another host can have other causes, such as an invalid certificate.
 */
export class NotConnectedError extends KilnError {}

/** The disk server of a new disk does not accept connections, or does not answer. */
export class DiskServerError extends KilnError {}

/** The back end of a new vhost-user device does not accept connections. */
export class BackEndError extends KilnError {}

/** The server of a remote VM refused the access token or the certificate of the client. */
export class AccessDeniedError extends KilnError {}

/** The request requires open files, which cannot be sent to another host. */
export class NotPossibleRemotelyError extends KilnError {}

/** The connection ended before the response arrived. Kiln may have handled the request or not. */
export class ConnectionLostError extends KilnError {}

/** The response is invalid: the server is not Kiln, or its version is too new. */
export class InvalidResponseError extends KilnError {}

/** A Kiln process did not start. */
export class LaunchError extends KilnError {}

/** The guest is running, but no program listens on the port. */
export class PortClosedError extends KilnError {}

/** The agent in a guest refused a request, or its response is invalid. */
export class AgentError extends KilnError {}

/**
 * The agent in the guest is from a release without this operation. Replace the program `kiln-agent` in
 * the image of the guest.
 */
export class AgentTooOldError extends AgentError {}

/** The guest has sent more than the maximum size of a copy. */
export class CopyTooLargeError extends AgentError {}

/** A command has written more than the maximum size of its output, and was killed. */
export class OutputTooLargeError extends AgentError {
  /** The beginning of the standard output, after {@link Agent.run}. */
  stdout: string | Buffer | undefined;
  /** The beginning of the standard error, after {@link Agent.run}. */
  stderr: string | Buffer | undefined;
}

/** The server in the guest has aborted the connection. */
export class GuestConnectionResetError extends AgentError {
  /** The code of the same error of a `Socket`. */
  readonly code = "ECONNRESET";
}

/** The program, file, directory or user does not exist in the guest. */
export class GuestFileNotFoundError extends AgentError {}

/** The guest denied the permission for the operation. */
export class GuestPermissionError extends AgentError {}
