/** A client of the Kiln API. */

import { constants } from "node:fs";
import { open, unlink } from "node:fs/promises";
import type { Socket } from "node:net";
import { resolve } from "node:path";
import type { Readable } from "node:stream";

import { Agent, type AgentOptions } from "./agent.js";
import { parseDocument } from "./checked-document.js";
import type {
  ClientOptions,
  CreateOptions,
  EventsOptions,
  ForkOptions,
  MigrationOptions,
  RequestOptions,
  RestoreOptions,
  SnapshotOptions,
} from "./client-options.js";
import {
  connectionError,
  type HttpRequest,
  onAbort,
  readBody,
  readDocument,
  send,
  socketOf,
  type Target,
  upgrade,
  withoutRequest,
} from "./connection.js";
import { filesOfSnapshot, filesOfSpec } from "./descriptors.js";
import {
  type BalloonStatus,
  type CreateVm,
  type DiskSpec,
  type Dump,
  ErrorCode,
  type Event,
  type Forks as ForksAnswer,
  type HostDeviceSpec,
  type LayerCounts,
  type MigrateVm,
  type NetworkSpec,
  type PmemSpec,
  type ReclaimedMemory,
  type SavedVm,
  type ShareSpec,
  type Snapshot,
  type Stop,
  type UpdateVm,
  type Version,
  type VhostUserSpec,
  type Vm,
  type VmList,
  type VmSpec,
  type WorkingSet,
} from "./documents.js";
import { storeDump, withNewFile } from "./dumps.js";
import {
  ConnectionLostError,
  InvalidResponseError,
  NotConnectedError,
  ProblemError,
} from "./errors.js";
import { Forking } from "./forking.js";
import type { Child, ChildNetwork, Forks } from "./forks.js";
import { connectToPort, type GuestVsock, INTERVAL_MS, REMOTE_INTERVAL_MS } from "./guest.js";
import { connectToDestination, unknownOutcome } from "./migration.js";
import { directFlag, freeId, hasDevice, hasShare, NewDevice } from "./new-device.js";
import { addNetworks } from "./passed-networks.js";
import { checkFileCount, type PassedFile } from "./relay.js";
import {
  type Credentials,
  type RemoteHost,
  readRemoteHost,
  type TokenCredentials,
} from "./remote.js";
import { storeSnapshot } from "./snapshot-stream.js";
import { disksToSave, NewSnapshot, readSnapshotId, withNewWorkingSet } from "./snapshots.js";
import { pause, withTimeLimit } from "./time-limit.js";
import { withoutUnacceptedVhost } from "./vhost.js";

const MAX_EVENT_SIZE = 1 << 20;

/** The format of a trace context of W3C Trace Context. */
const TRACE_CONTEXT = /^[0-9a-f]{2}-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}$/;

/**
 * A client of a Kiln process on this host or on another one.
 *
 * Each request uses its own connection, so a client does not need to be closed, and requests can run
 * concurrently. {@link launch} starts a process, and {@link Client.remote} connects to another host.
 * The socket of a VM that `kiln run --detach` has created is `$XDG_RUNTIME_DIR/kiln/NAME/api.sock` or
 * `/run/kiln/NAME/api.sock`.
 */
export class Client {
  readonly #server: string | RemoteHost;
  readonly #options: ClientOptions;
  #traceparent: string | undefined;

  /** Creates a client for a process on this host. This does not connect yet. */
  constructor(socket: string, options?: ClientOptions);
  /** @internal */
  constructor(server: string | RemoteHost, options?: ClientOptions);
  constructor(server: string | RemoteHost, options: ClientOptions = {}) {
    this.#server = server;
    this.#options = options;
  }

  /**
   * Returns the client for a VM on another host, which `kiln expose` serves there, or a gateway that
   * serves several VMs.
   *
   * This reads the credentials, but does not connect yet:
   *
   * ```ts
   * const client = await Client.remote("10.0.0.2:7443", {
   *   certificate: "client.pem",
   *   key: "client.key",
   *   hostAuthority: "clients.pem",
   * });
   * ```
   *
   * All paths in requests are those of the host of the VM, except for the directory of
   * {@link snapshot}. A TCP connection cannot carry open files, so {@link fork}, {@link addDisk},
   * {@link addNetwork}, {@link recordWorkingSet} and paths such as `/dev/fd/5` reject with a
   * {@link NotPossibleRemotelyError}. If the host refuses the certificate of the client, the first
   * request rejects with a {@link ConnectionLostError}.
   *
   * The address can also be a URL with a path, which precedes that of the API. Its default port is
   * 443. A gateway can identify its clients by access tokens:
   *
   * ```ts
   * const client = await Client.remote("https://gateway.example/team", {
   *   token: await readFile("/run/secrets/kiln-token", "utf8"),
   * });
   * ```
   *
   * The client sends the token with each request, only to this host and only over TLS. It never
   * follows a redirection. If the gateway refuses the token, a request rejects with an
   * {@link AccessDeniedError}. A client keeps its token, so create another client for a new one.
   */
  static async remote(
    address: string,
    credentials: Credentials | TokenCredentials,
    options?: ClientOptions,
  ): Promise<Client> {
    return new Client(await readRemoteHost(address, credentials), options);
  }

  /** The path of the socket, or `undefined` if the VM is on another host. */
  get socket(): string | undefined {
    return typeof this.#server === "string" ? this.#server : undefined;
  }

  /** Returns a client with the same options for another socket. */
  withSocket(socket: string): Client {
    return new Client(socket, this.#options);
  }

  /**
   * Returns a client for the same process whose requests belong to a trace of OpenTelemetry.
   *
   * `traceparent` is the context of the current span, in the format of the HTTP header of the same
   * name of W3C Trace Context. An invalid value has no effect, as the specification requires. How the
   * `kiln` process exports its spans is in
   * https://github.com/konradasb/kiln/blob/main/docs/tracing.md.
   */
  withTraceContext(traceparent: string): Client {
    const client = new Client(this.#server, this.#options);
    client.#traceparent = TRACE_CONTEXT.test(traceparent) ? traceparent : undefined;
    return client;
  }

  /**
   * Creates a VM without starting it. A Kiln process has at most one VM.
   *
   * A path such as `/dev/fd/5`, which is also valid as the `tap` of a network card, refers to file
   * descriptor 5 of this process. Kiln receives the open file, so it does not need permission to open
   * it. A layer of a disk can also be a file in an open directory, such as `/dev/fd/5/base.layer`.
   */
  async create(spec: VmSpec, options?: CreateOptions): Promise<Vm> {
    return this.#create({ spec, start: false }, filesOfSpec(spec), options);
  }

  /** Creates a VM and starts it. */
  async run(spec: VmSpec, options?: CreateOptions): Promise<Vm> {
    return this.#create({ spec, start: true }, filesOfSpec(spec), options);
  }

  /**
   * Restores a VM from the snapshot in a directory, in the process of this client.
   *
   * The VM has the name and the paths of the saved VM, except for the overrides. A snapshot can be
   * restored any number of times, if each VM has its own overlays, networks and sockets.
   *
   * The path can also be that of a file or named pipe with a stream of {@link streamSnapshot}.
   * `/dev/fd/N` is an open directory or file of this process. A stream must be a full snapshot in which each
   * disk has a temporary overlay. It is read to its end before the VM exists.
   */
  async restore(directory: string, options: RestoreOptions = {}): Promise<Vm> {
    const { memoryServer, memoryTimeoutMs, diskServer } = options;
    const snapshot: SavedVm = {
      path: resolve(directory),
      parents: (options.parents ?? []).map((parent) => resolve(parent)),
      ...(options.files === undefined ? {} : { files: withAbsoluteKeys(options.files) }),
      memory: {
        load: options.load ?? "lazy",
        ...(memoryServer === undefined ? {} : { source: "server", socket: resolve(memoryServer) }),
        ...(memoryTimeoutMs === undefined ? {} : { timeout_ms: Math.round(memoryTimeoutMs) }),
      },
      ...(diskServer === undefined
        ? {}
        : { disk_server: { ...diskServer, socket: resolve(diskServer.socket) } }),
      overrides: options.overrides ?? {},
      clock: options.clock ?? "catch-up",
    };
    return this.#create({ snapshot, start: !options.paused }, filesOfSnapshot(snapshot), options);
  }

  /** Returns all VMs of the process, of which there is at most one. */
  async vms(options?: RequestOptions): Promise<Vm[]> {
    const request: HttpRequest = { method: "GET", path: "/v1/vms" };
    return (await this.#fetch<VmList>("VmList", request, options)).vms;
  }

  /** Returns a VM. */
  vm(name: string, options?: RequestOptions): Promise<Vm> {
    return this.#fetch("Vm", { method: "GET", path: pathOf(name) }, options);
  }

  /** Starts a new or stopped VM. */
  start(name: string, options?: RequestOptions): Promise<Vm> {
    return this.#act(name, "start", options);
  }

  /**
   * Presses the ACPI power button of a VM.
   *
   * The guest may take its time or ignore the request. {@link wait} returns when the VM has stopped.
   */
  shutdown(name: string, options?: RequestOptions): Promise<Vm> {
    return this.#act(name, "shutdown", options);
  }

  /** Kills a VM immediately, without a shutdown of the guest. The VM can be started again. */
  stop(name: string, options?: RequestOptions): Promise<Vm> {
    return this.#act(name, "stop", options);
  }

  /** Pauses a running VM. Its devices complete outstanding requests. */
  pause(name: string, options?: RequestOptions): Promise<Vm> {
    return this.#act(name, "pause", options);
  }

  /** Resumes a paused VM. */
  resume(name: string, options?: RequestOptions): Promise<Vm> {
    return this.#act(name, "resume", options);
  }

  /**
   * Changes a VM. Fields that are not in the update stay as they are. Only the deadline of a
   * stopped VM can change.
   */
  update(name: string, update: UpdateVm, options?: RequestOptions): Promise<Vm> {
    const request: HttpRequest = { method: "PATCH", path: pathOf(name), document: update };
    return this.#fetch("Vm", request, options);
  }

  /** Returns the state of a VM's balloon, and the memory statistics of a running guest. */
  balloon(name: string, options?: RequestOptions): Promise<BalloonStatus> {
    return this.#fetch("BalloonStatus", { method: "GET", path: pathOf(name, "balloon") }, options);
  }

  /**
   * Reclaims all free memory of a guest, for example before a snapshot or a fork.
   *
   * Returns the amount of host memory that was freed, such as `412MiB`. It is `0B` if the driver of
   * the guest has no free page hinting. The guest must be running and have a balloon.
   */
  async reclaimMemory(name: string, options?: RequestOptions): Promise<string> {
    const request: HttpRequest = { method: "POST", path: pathOf(name, "balloon", "reclaim") };
    return (await this.#fetch<ReclaimedMemory>("ReclaimedMemory", request, options)).size;
  }

  /** Kills and removes a VM. Its process then exits. */
  async delete(name: string, options?: RequestOptions): Promise<void> {
    const signal = this.#signal(options);
    const response = await this.#send({ method: "DELETE", path: pathOf(name) }, signal);
    await readBody(response, signal);
  }

  /**
   * Returns the version of the Kiln process, and its features on this host.
   *
   * To find out whether a feature is available, look it up in `features` rather than compare
   * versions. The same version can have fewer features on another host.
   */
  version(options?: RequestOptions): Promise<Version> {
    return this.#fetch("Version", { method: "GET", path: "/v1/version" }, options);
  }

  /**
   * Returns the metrics of the VMs, in the text format of Prometheus.
   *
   * https://github.com/konradasb/kiln/blob/main/docs/metrics.md describes each of them.
   */
  async metrics(options?: RequestOptions): Promise<string> {
    const signal = this.#signal(options);
    return readBody(await this.#send({ method: "GET", path: "/v1/metrics" }, signal), signal);
  }

  /**
   * Returns the events of a VM: first those in the past, and then new ones as they occur.
   *
   * The iteration ends when the VM is deleted or its process ends. The `timeoutMs` of the client does
   * not apply, except to a check of a remote VM at the end.
   */
  async *events(name: string, options: EventsOptions = {}): AsyncGenerator<Event, void, void> {
    const { after, signal } = options;
    const response = await this.#send(
      {
        method: "GET",
        path: pathOf(name, "events"),
        headers: after === undefined ? {} : { "Last-Event-ID": String(after) },
      },
      signal,
    );
    try {
      let rest = "";
      for await (const text of response.setEncoding("utf8") as AsyncIterable<string>) {
        const lines = (rest + text).split("\n");
        rest = lines.pop() ?? "";
        if (rest.length > MAX_EVENT_SIZE) {
          throw new InvalidResponseError("an event exceeds the maximum size");
        }
        for (const line of lines) {
          // The document also contains the ID. All other lines are irrelevant.
          if (line.startsWith("data:")) {
            yield parseDocument<Event>("Event", line.slice("data:".length));
          }
        }
      }
      // An abort can look like the end of the response.
      signal?.throwIfAborted();
      await this.#checkEnd(name, signal);
    } catch (error) {
      signal?.throwIfAborted();
      throw connectionError(error);
    } finally {
      response.destroy();
    }
  }

  /**
   * Checks after the end of the events of a VM that the VM no longer exists. Node.js does not report
   * that a TLS connection was cut, so the end of the events alone does not show this.
   */
  async #checkEnd(name: string, signal?: AbortSignal): Promise<void> {
    if (typeof this.#server === "string") {
      return;
    }
    try {
      await this.vm(name, { signal });
    } catch (error) {
      const isDeleted =
        error instanceof ProblemError && error.problem.code === ErrorCode.VmNotFound;
      // A gateway accepts connections without the process of the VM, and then closes them.
      if (isDeleted || error instanceof ConnectionLostError) {
        return;
      }
      throw error;
    }
    throw new ConnectionLostError("the connection ended early: the VM still exists");
  }

  /** Waits until a VM has stopped, and returns the reason. The `timeoutMs` does not apply. */
  async wait(name: string, options: RequestOptions = {}): Promise<Stop> {
    for await (const event of this.events(name, options)) {
      if (event.type !== "stopped" && event.type !== "missed") {
        continue;
      }
      try {
        // The VM may have been started again since then.
        const { state, stop } = await this.#vmAfterStop(name, options);
        if (state === "stopped" && stop) {
          return stop;
        }
      } catch (error) {
        // With `on_stop = exit`, the process ends too.
        const hasEnded = error instanceof NotConnectedError || error instanceof ConnectionLostError;
        if (event.type === "stopped" && hasEnded) {
          return event.stop;
        }
        throw error;
      }
    }
    throw new ConnectionLostError("the VM no longer exists");
  }

  /** Returns a VM whose process may be ending. */
  async #vmAfterStop(name: string, options: RequestOptions): Promise<Vm> {
    try {
      return await this.vm(name, options);
    } catch (error) {
      if (!(error instanceof ConnectionLostError)) {
        throw error;
      }
      // The process may have ended after the kernel accepted the connection. If so, the second
      // request cannot connect. For a remote VM, it can lose the connection too, because the gateway
      // accepts connections without the process.
      return await this.vm(name, options);
    }
  }

  /**
   * Connects to the console of a VM.
   *
   * The connection receives the output of the guest from now on, and sends input to the guest. It ends
   * when the VM stops.
   */
  console(name: string, options?: RequestOptions): Promise<Socket> {
    const path = pathOf(name, "console");
    return upgrade(this.#target(), path, "kiln-console", this.#signal(options));
  }

  /**
   * Attaches a debugger to the kernel of a guest.
   *
   * The connection carries the remote protocol of GDB, which
   * https://github.com/konradasb/kiln/blob/main/docs/debugging.md describes. The VM is paused until
   * the debugger continues it. After the end of the connection, the guest continues, unless the VM
   * was paused before. The signal and the time limit of the client apply only until the promise is
   * fulfilled.
   *
   * If the VM already has a debugger, the promise is rejected with a {@link ProblemError} whose code
   * is {@link ErrorCode.DebuggerAttached}.
   */
  debugger(name: string, options?: RequestOptions): Promise<Socket> {
    const path = pathOf(name, "debugger");
    return upgrade(this.#target(), path, "kiln-debugger", this.#signal(options));
  }

  /**
   * Connects to a vsock port of a guest, like the function {@link connectToGuest}.
   *
   * The VM can be on another host, because the connection uses the API instead of the vsock socket.
   * The time limit of the client does not apply.
   */
  connectToGuest(name: string, port: number, options: RequestOptions = {}): Promise<Socket> {
    return connectToPort(this.#vsock(name), port, options.signal);
  }

  /** Returns a client of the agent in a guest, which can be on another host. It does not connect yet. */
  agent(name: string, options?: AgentOptions): Agent {
    return new Agent(this.#vsock(name), options);
  }

  /** Returns the access to the vsock of a guest through the API. */
  #vsock(name: string): GuestVsock {
    return {
      open: (signal) => upgrade(this.#target(), pathOf(name, "vsock"), "kiln-vsock", signal),
      intervalMs: this.#intervalMs(),
    };
  }

  /** Returns the interval between two attempts or checks. */
  #intervalMs(): number {
    return this.socket === undefined ? REMOTE_INTERVAL_MS : INTERVAL_MS;
  }

  /**
   * Saves a VM to a new directory. {@link restore} restores it in another process.
   *
   * The guest runs while its memory and disks are copied, except for a short pause, and the snapshot
   * contains the state at that pause. The promise resolves when the snapshot is on disk. This process
   * creates the files and passes them on, so the process of the VM can belong to another user, or
   * have no access to files. After a failure the directory is removed. A snapshot contains all
   * secrets of the guest, and only this user can read it.
   *
   * The `signal` cancels the snapshot. The directory is then removed, and a VM that was paused for
   * the snapshot resumes at once.
   *
   * The directory is always on the host of this program, even if the VM is on another host. A remote VM
   * is paused until all data has arrived.
   */
  async snapshot(
    name: string,
    directory: string,
    options: SnapshotOptions = {},
  ): Promise<Snapshot> {
    if (this.socket === undefined) {
      const signal = this.#signal(options);
      const response = await this.streamSnapshot(name, options);
      const stopWatching = onAbort(signal, (reason) => response.destroy(reason));
      try {
        return await storeSnapshot(response, directory);
      } catch (error) {
        signal?.throwIfAborted();
        throw error;
      } finally {
        stopWatching();
        response.destroy();
      }
    }
    const disks = disksToSave(await this.vm(name, options), options.withDisks ?? false);
    // Each disk has a file, and so have the state and the memory.
    checkFileCount(2 + disks.length);
    const created = await NewSnapshot.create(directory, disks, options.changesSince);
    try {
      const request: HttpRequest = {
        method: "POST",
        path: pathOf(name, "snapshots"),
        document: created.request,
        files: created.files,
      };
      const snapshot = await this.#fetch<Snapshot>("Snapshot", request, options);
      await created.close();
      return snapshot;
    } catch (error) {
      await created.remove();
      throw error;
    }
  }

  /**
   * Saves a VM to a stream.
   *
   * The VM is paused until the reader has taken all of the stream, and then resumes if it was
   * running. `kiln snapshot receive` stores the stream as a directory, and {@link restore} accepts it
   * from a file or a pipe. Both refuse an incomplete one. The signal ends the stream too, but
   * `timeoutMs` applies only until it begins.
   */
  async streamSnapshot(name: string, options: SnapshotOptions = {}): Promise<Readable> {
    const disks = disksToSave(await this.vm(name, options), options.withDisks ?? false);
    const start = new AbortController();
    const stopWatching = forwardAbort(this.#signal(options), start);
    try {
      const response = await this.#send(
        {
          method: "POST",
          path: pathOf(name, "snapshots"),
          document: { stream: { parent: options.changesSince, disks } },
        },
        start.signal,
      );
      response.once("close", forwardAbort(options.signal, start));
      return typeof this.#server === "string" ? response : withoutRequest(response);
    } finally {
      stopWatching();
    }
  }

  /**
   * Writes a crash dump of a VM to a new file.
   *
   * The dump is an ELF core file with the memory of the guest and the registers of its vCPUs. Debuggers
   * such as `crash` and `drgn` can read it. The guest continues to run while its memory is copied, except
   * for a short pause.
   *
   * The file is always on the host of this program. A VM on another host is paused until all data has
   * arrived. No file remains after a failure or an abort. The dump contains all secrets in the memory of
   * the guest, so only this user can read it.
   */
  createDump(name: string, path: string, options: RequestOptions = {}): Promise<Dump> {
    const request: HttpRequest = { method: "POST", path: pathOf(name, "dumps") };
    return withNewFile(path, async (file) => {
      if (this.socket !== undefined) {
        const files = [{ descriptor: file.fd }];
        const local = { ...request, document: { file: { fd: 0 } }, files };
        return await this.#fetch<Dump>("Dump", local, options);
      }
      const signal = this.#signal(options);
      const response = await this.#send({ ...request, document: { stream: {} } }, signal);
      try {
        return await storeDump(response, file);
      } catch (error) {
        signal?.throwIfAborted();
        throw error;
      } finally {
        response.destroy();
      }
    });
  }

  /**
   * Records the memory that a VM has accessed since it was restored from a snapshot.
   *
   * It adds this working set to the snapshot in the directory, which reduces the startup time of later
   * restores. The VM continues to run. One recording is sufficient. Use a VM that was restored and has
   * just performed the typical first operations of later VMs.
   */
  async recordWorkingSet(
    name: string,
    directory: string,
    options?: RequestOptions,
  ): Promise<WorkingSet> {
    socketOf(this.#target());
    const snapshot = await readSnapshotId(directory);
    return withNewWorkingSet(directory, (file) => {
      const request: HttpRequest = {
        method: "POST",
        path: pathOf(name, "working-set"),
        document: { snapshot, file: { fd: 0 } },
        files: [file],
      };
      return this.#fetch<WorkingSet>("WorkingSet", request, options);
    });
  }

  /**
   * Creates clones of a VM, each in its own process, from its current memory and disks.
   *
   * The VM is paused for some milliseconds. Its spec requires `lifecycle.forkable`, and an overlay for
   * each writable disk:
   *
   * ```ts
   * const { children } = await client.fork("web", [
   *   { name: "web-1", socket: "/run/web-1.sock", vsock: "/run/web-1.vsock" },
   *   { name: "web-2", socket: "/run/web-2.sock", vsock: "/run/web-2.vsock" },
   * ]);
   * ```
   *
   * After an error or an abort, all children are killed and their files are removed. If the host cannot
   * create some of the children, the others exist, and {@link ForkedChild.error} contains the reason.
   *
   * A request can contain 253 open files, which is enough for 60 children with two sockets and one
   * overlay each. For more children, pause the VM and fork it several times.
   *
   * If the parent has an `automatic` or `user` network, each child needs another one. With
   * `{ create: true }` in {@link Child.networks}, this method creates it.
   */
  async fork(name: string, children: readonly Child[], options: ForkOptions = {}): Promise<Forks> {
    socketOf(this.#target());
    const vm = await this.vm(name, options);
    const { timeoutMs: _, ...patient } = this.#options;
    const forking = await Forking.prepare({
      parent: this,
      patientParent: new Client(this.#server, patient),
      deleteChild: async (created, child, signal) => {
        const target = { ...this.#target(), server: created.path, created };
        await readBody(
          await send(target, { method: "DELETE", path: pathOf(child) }, signal),
          signal,
        );
      },
      vm: await withoutUnacceptedVhost(vm, () => this.version(options)),
      children,
      overlays: options.overlays ?? {},
      paused: options.paused ?? false,
    });
    let isSent = true;
    try {
      const request: HttpRequest = {
        method: "POST",
        path: pathOf(name, "forks"),
        document: forking.request,
        files: forking.files,
        onNotSent: () => {
          isSent = false;
        },
      };
      return await forking.finish(await this.#fetch<ForksAnswer>("Forks", request, options));
    } catch (error) {
      await (isSent ? forking.undo(error) : forking.undoUnsent());
      throw error;
    } finally {
      await forking.close();
    }
  }

  /**
   * Adds a disk to a running VM, and returns the VM. The guest detects the disk without a rescan.
   *
   * ```ts
   * await client.addDisk("web", { id: "data", path: "/images/data.img" });
   * ```
   *
   * The spec of the VM requires `lifecycle.hotplug`. This method opens the image, and creates the
   * overlay if it does not exist. If the disk has a disk server, this method connects to it, and
   * waits for its answer. A disk without an ID gets the first free one, such as `disk1`.
   */
  async addDisk(name: string, disk: DiskSpec, options?: RequestOptions): Promise<Vm> {
    socketOf(this.#target());
    const id = disk.id ?? freeId(await this.vm(name, options), "disk");
    const device = new NewDevice();
    let isSent = false;
    try {
      const document = await device.disk({ ...disk, id });
      isSent = true;
      const path = pathOf(name, "disks", id);
      const request: HttpRequest = {
        method: "PUT",
        path,
        document,
        files: device.files,
        onNotSent: () => {
          isSent = false;
        },
      };
      return await this.#fetch<Vm>("Vm", request, options);
    } catch (error) {
      // After any other error, the VM may use the overlay.
      const isRefused = error instanceof ProblemError || error instanceof NotConnectedError;
      isSent &&= !isRefused;
      throw error;
    } finally {
      if (device.overlay) {
        device.overlay.isUsed = isSent;
      }
      await device.close();
    }
  }

  /**
   * Migrates a VM to the process of another client, which must have no VM yet. Returns the stopped VM.
   *
   * The guest runs while its memory is copied, except for a short pause at the end. On success, the VM
   * runs at the destination, and this process has a stopped VM with the reason `migrated`:
   *
   * ```ts
   * const destination = await Client.remote("10.0.0.3:7443", credentials);
   * await source.migrate("web", destination);
   * await source.delete("web");
   * ```
   *
   * The destination can be on another host, but the VM must be on this one. All disks must be on
   * storage that both hosts share, except the contents of each `temporary_overlay` and of the overlays
   * in `copyOverlays`, which are copied. For a destination on another host, all data passes through
   * this process, which must exist until the end.
   *
   * The `signal` cancels the migration. After the source has released the VM, a cancellation is too
   * late: the result is then that of the migration, and arrives within 15 seconds. Without a
   * response, the code of the error is `ErrorCode.MigrationOutcomeUnknown`, and its `cause` is the
   * reason of the signal.
   *
   * After an error, the guest continues to run at the source, except after this code or a
   * {@link ConnectionLostError}. The guest may then run at the destination.
   */
  async migrate(name: string, destination: Client, options: MigrationOptions = {}): Promise<Vm> {
    socketOf(this.#target());
    // This reports a wrong name before the destination waits for a VM.
    await this.vm(name, options);
    const socket = await connectToDestination(
      destination.#target(),
      options.overrides ?? {},
      destination.#signal(options),
    );
    try {
      const { maxPauseMs, copyOverlays = [] } = options;
      const document: MigrateVm = {
        connection: { fd: 0 },
        ...(maxPauseMs === undefined ? {} : { max_pause_ms: Math.max(1, Math.round(maxPauseMs)) }),
        ...(copyOverlays.length === 0 ? {} : { copy_overlays: [...copyOverlays] }),
      };
      const path = pathOf(name, "migrations");
      return await this.#sendMigration(
        { method: "POST", path, document, files: [{ socket }] },
        options,
      );
    } finally {
      socket.destroy();
    }
  }

  /** Requests a migration. After a cancellation, the result is still that of the migration. */
  async #sendMigration(request: HttpRequest, options: RequestOptions): Promise<Vm> {
    const signal = this.#signal(options);
    let isSent = true;
    const onNotSent = () => {
      isSent = false;
    };
    try {
      const response = await this.#send({ ...request, hasLateOutcome: true, onNotSent }, signal);
      return await readDocument<Vm>("Vm", response, signal);
    } catch (error) {
      const code = error instanceof ProblemError ? error.code : undefined;
      if (signal?.aborted && isSent && code === undefined) {
        throw unknownOutcome(signal.reason);
      }
      if (code === undefined || code === ErrorCode.MigrationInterrupted) {
        signal?.throwIfAborted();
      }
      throw error;
    }
  }

  /**
   * Replaces the lowest `count` layers of a disk with the merged layer in a file, and returns the VM.
   *
   * The content of the disk stays the same. The spec of the VM requires `lifecycle.forkable`, and the
   * guest is paused during the replacement. The command `kiln disk merge` creates the file from the
   * lowest layers in the spec, also while the VM is running. The file can also contain the layers
   * of {@link mergeUnlistedLayers}.
   */
  async useMergedLayer(
    name: string,
    disk: string,
    count: number,
    merged: string,
    options?: RequestOptions,
  ): Promise<Vm> {
    socketOf(this.#target());
    const { spec } = await this.vm(name, options);
    const current = spec.disks?.find(({ id }) => id === disk);
    const file = await open(merged, constants.O_RDONLY | directFlag(current));
    try {
      const request: HttpRequest = {
        method: "PUT",
        path: pathOf(name, "disks", disk, "merged-layer"),
        document: { count, path: resolve(merged), layer: { fd: 0 } },
        files: [{ descriptor: file.fd }],
      };
      return await this.#fetch<Vm>("Vm", request, options);
    } finally {
      await file.close();
    }
  }

  /**
   * Merges the layers of a disk that its spec does not contain into a new file, and returns the
   * numbers of the layers.
   *
   * They are former temporary overlays, which have no path, or come from a snapshot below a
   * temporary overlay. The spec of the VM requires `lifecycle.forkable`. The guest is paused
   * briefly at the start, and runs during the merge.
   *
   * If the spec contains no layers, {@link useMergedLayer} can replace the layers with this file.
   * Otherwise, merge the file with the layers in the spec first. The command `kiln disk merge --vm`
   * performs all steps.
   *
   * Only this user can read the file. No file remains after a failure or an abort, or if the disk
   * has no such layers.
   */
  async mergeUnlistedLayers(
    name: string,
    disk: string,
    merged: string,
    options?: RequestOptions,
  ): Promise<LayerCounts> {
    socketOf(this.#target());
    const counts = await withNewFile(merged, (file) => {
      const request: HttpRequest = {
        method: "POST",
        path: pathOf(name, "disks", disk, "unlisted-layers"),
        document: { file: { fd: 0 } },
        files: [{ descriptor: file.fd }],
      };
      return this.#fetch<LayerCounts>("LayerCounts", request, options);
    });
    if (counts.unlisted === 0) await unlink(merged);
    return counts;
  }

  /**
   * Adds a network card to a running VM, and returns the VM.
   *
   * The guest detects the card without a rescan, but has to configure its address itself. The spec of
   * the VM requires `lifecycle.hotplug`. A card without an ID gets the first free one, such as `net1`.
   *
   * The `backend` is the device, as for a child of a {@link fork}. By default, it is the `tap` of the
   * network card, or a new network if the backend in its spec is `automatic` or `user`.
   */
  async addNetwork(
    name: string,
    network: NetworkSpec,
    options: RequestOptions & { backend?: ChildNetwork } = {},
  ): Promise<Vm> {
    socketOf(this.#target());
    const id = network.id ?? freeId(await this.vm(name, options), "net");
    const device = new NewDevice();
    try {
      const document = await device.network({ ...network, id }, options.backend);
      const path = pathOf(name, "networks", id);
      const request: HttpRequest = { method: "PUT", path, document, files: device.files };
      return await this.#fetch<Vm>("Vm", request, options);
    } finally {
      await device.close();
    }
  }

  /**
   * Adds a shared directory to a running VM, and returns the VM.
   *
   * The guest detects the device without a rescan, and has to mount the directory by its tag. The
   * spec of the VM requires `lifecycle.hotplug`. A share without a tag gets the first free one, such
   * as `share0`.
   */
  async addShare(name: string, share: ShareSpec, options?: RequestOptions): Promise<Vm> {
    socketOf(this.#target());
    const tag = share.tag ?? freeId(await this.vm(name, options), "share");
    const device = new NewDevice();
    try {
      const document = await device.share({ ...share, tag });
      const path = pathOf(name, "shares", tag);
      const request: HttpRequest = { method: "PUT", path, document, files: device.files };
      return await this.#fetch<Vm>("Vm", request, options);
    } finally {
      await device.close();
    }
  }

  /**
   * Adds a device that another process implements to a running VM, and returns the VM.
   *
   * The guest detects the device without a rescan. The back end must already listen at the socket.
   * The spec of the VM requires `lifecycle.hotplug` and `memory.shared`. A device without an ID gets
   * the first free one, such as `vhost0`.
   */
  async addVhostUser(name: string, given: VhostUserSpec, options?: RequestOptions): Promise<Vm> {
    socketOf(this.#target());
    const id = given.id ?? freeId(await this.vm(name, options), "vhost");
    const device = new NewDevice();
    const document = device.vhostUser({ ...given, id });
    const path = pathOf(name, "vhost-user", id);
    const request: HttpRequest = { method: "PUT", path, document, files: device.files };
    return this.#fetch<Vm>("Vm", request, options);
  }

  /**
   * Adds a pmem device to a running VM, and returns the VM.
   *
   * The guest detects the device without a rescan, and has to mount its file system itself. The spec
   * of the VM requires `lifecycle.hotplug`. A device without an ID gets the first free one, such as
   * `pmem0`.
   */
  async addPmem(name: string, pmem: PmemSpec, options?: RequestOptions): Promise<Vm> {
    socketOf(this.#target());
    const id = pmem.id ?? freeId(await this.vm(name, options), "pmem");
    const device = new NewDevice();
    try {
      const document = await device.pmem({ ...pmem, id });
      const path = pathOf(name, "pmem", id);
      const request: HttpRequest = { method: "PUT", path, document, files: device.files };
      return await this.#fetch<Vm>("Vm", request, options);
    } finally {
      await device.close();
    }
  }

  /**
   * Adds a PCI device of the host to a running VM, and returns the VM.
   *
   * The guest detects the device without a rescan. The device must be bound to `vfio-pci`, and the
   * spec of the VM requires `lifecycle.hotplug`. A device without an ID gets the first free one, such
   * as `host0`.
   *
   * The first such device pins the whole memory of the guest, so the call takes longer for a larger
   * VM.
   */
  async addHostDevice(
    name: string,
    hostDevice: HostDeviceSpec,
    options?: RequestOptions,
  ): Promise<Vm> {
    socketOf(this.#target());
    const id = hostDevice.id ?? freeId(await this.vm(name, options), "host");
    const device = new NewDevice();
    try {
      const document = await device.hostDevice({ ...hostDevice, id });
      const path = pathOf(name, "host-devices", id);
      const request: HttpRequest = { method: "PUT", path, document, files: device.files };
      return await this.#fetch<Vm>("Vm", request, options);
    } finally {
      await device.close();
    }
  }

  /**
   * Requests the guest to release the disk with this ID, and waits until it has done so.
   *
   * Unmount the file systems of the disk in the guest first. A guest that is still booting may miss
   * the request, so pass a `signal` with a time limit. The request stays in effect after that, and
   * another call notifies the guest again. The `timeoutMs` of the client applies to each request.
   *
   * If the host could not write the last writes of the guest to the overlay of the disk, the promise
   * is rejected with a {@link ProblemError} whose code is {@link ErrorCode.HostExhausted}. The guest
   * has released the disk in this case.
   */
  removeDisk(name: string, id: string, options?: RequestOptions): Promise<void> {
    return this.#removeDevice(name, "disks", id, options);
  }

  /** Requests the guest to release a network card, and waits like {@link removeDisk}. */
  removeNetwork(name: string, id: string, options?: RequestOptions): Promise<void> {
    return this.#removeDevice(name, "networks", id, options);
  }

  /**
   * Requests the guest to release the shared directory with this tag, and waits like
   * {@link removeDisk}. Unmount the directory in the guest first. The files on the host remain.
   */
  removeShare(name: string, tag: string, options?: RequestOptions): Promise<void> {
    return this.#removeDevice(name, "shares", tag, options);
  }

  /**
   * Requests the guest to release a vhost-user device, and waits like {@link removeDisk}. Kiln closes
   * the connection to the back end after the removal.
   */
  removeVhostUser(name: string, id: string, options?: RequestOptions): Promise<void> {
    return this.#removeDevice(name, "vhost-user", id, options);
  }

  /**
   * Requests the guest to release a pmem device, and waits like {@link removeDisk}. Unmount its file
   * system in the guest first. The image on the host remains.
   */
  removePmem(name: string, id: string, options?: RequestOptions): Promise<void> {
    return this.#removeDevice(name, "pmem", id, options);
  }

  /**
   * Requests the guest to release a PCI device of the host, and waits like {@link removeDisk}. The
   * host can use the device again afterwards.
   */
  removeHostDevice(name: string, id: string, options?: RequestOptions): Promise<void> {
    return this.#removeDevice(name, "host-devices", id, options);
  }

  async #removeDevice(
    name: string,
    kind: string,
    id: string,
    options?: RequestOptions,
  ): Promise<void> {
    const path = pathOf(name, kind, id);
    let vm = await this.#fetch<Vm>("Vm", { method: "DELETE", path }, options);
    // A tag can be the same as the ID of another device.
    const isPresent = kind === "shares" ? hasShare : hasDevice;
    while (vm.state !== "stopped" && isPresent(vm, id)) {
      await pause(this.#intervalMs(), options?.signal);
      vm = await this.vm(name, options);
    }
    const lost = new Map(Object.entries(vm.lost_writes ?? {}));
    const problem = kind === "shares" ? undefined : lost.get(id);
    if (problem !== undefined) {
      throw new ProblemError(problem);
    }
  }

  #create(document: CreateVm, files: PassedFile[], options: CreateOptions = {}): Promise<Vm> {
    addNetworks(document, files, options.networks ?? {});
    return this.#fetch("Vm", { method: "POST", path: "/v1/vms", document, files }, options);
  }

  #act(name: string, action: string, options?: RequestOptions): Promise<Vm> {
    return this.#fetch("Vm", { method: "POST", path: pathOf(name, action) }, options);
  }

  /** Sends a request, and returns the document in the response. */
  async #fetch<T>(document: string, request: HttpRequest, options?: RequestOptions): Promise<T> {
    const signal = this.#signal(options);
    return readDocument<T>(document, await this.#send(request, signal), signal);
  }

  #send(request: HttpRequest, signal: AbortSignal | undefined) {
    return send(this.#target(), request, signal);
  }

  #target(): Target {
    return {
      server: this.#server,
      command: this.#options.command ?? ["kiln"],
      traceparent: this.#traceparent,
    };
  }

  /** Returns the signal for a request, which includes the timeout. */
  #signal(options: RequestOptions = {}): AbortSignal | undefined {
    const { timeoutMs } = this.#options;
    return timeoutMs === undefined ? options.signal : withTimeLimit(options.signal, timeoutMs);
  }
}

/** Aborts a controller with a signal. Returns a function that stops this. */
function forwardAbort(signal: AbortSignal | undefined, controller: AbortController): () => void {
  return onAbort(signal, (reason) => controller.abort(reason));
}

/** Returns the path of a VM, or of something in it. Names and IDs can contain any characters. */
function pathOf(name: string, ...rest: string[]): string {
  return ["/v1/vms", ...[name, ...rest].map(encodeURIComponent)].join("/");
}

/** Makes the paths that are the keys of an object absolute. */
function withAbsoluteKeys(files: Readonly<Record<string, string>>): Record<string, string> {
  return Object.fromEntries(Object.entries(files).map(([path, file]) => [resolve(path), file]));
}
