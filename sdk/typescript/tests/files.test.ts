import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { EventEmitter, once } from "node:events";
import { constants, truncateSync } from "node:fs";
import { mkdir, open, readdir, readFile, rm, stat, symlink, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { join } from "node:path";
import { Readable } from "node:stream";
import { describe, type TestContext, test } from "node:test";
import { setTimeout } from "node:timers/promises";

import { storeDump } from "../src/dumps.js";
import {
  BackEndError,
  type Child,
  Client,
  ConnectionLostError,
  DiskServerError,
  ErrorCode,
  InvalidResponseError,
  KilnError,
  ProblemError,
  type Version,
  type Vm,
  type VmSpec,
} from "../src/index.js";
import { NewDevice } from "../src/new-device.js";
import { checkOverlay } from "../src/overlay-header.js";
import { findVfioFiles } from "../src/vfio.js";
import { withoutUnacceptedVhost } from "../src/vhost.js";
import {
  type Answer,
  FAKE_PROGRAM,
  fakeKiln,
  NOT_FOUND,
  newDirectory,
  overlayHeader,
  vmDocument,
  withEndlessRelay,
} from "./fakes.js";

/** Returns a client whose requests end after 3 seconds: enough to send one on a slow computer. */
function impatient(socket = ""): Client {
  return new Client(socket, { timeoutMs: 3000, command: FAKE_PROGRAM });
}

const SNAPSHOT = {
  id: "s2",
  kiln: "1.0.0",
  architecture: "x86_64",
  created: "2026-12-23T01:02:03Z",
  memory_size: "128MiB",
};

async function names(directory: string): Promise<string[]> {
  return (await readdir(directory)).sort();
}

describe("snapshots", () => {
  const disks = [
    { id: "a", path: "/a", overlay: "/a.o" },
    { id: "b", path: "/b" },
    { id: "c", path: "/c", temporary_overlay: "/tmp" },
  ];

  test("the client creates the files of a snapshot", async (t) => {
    const { client, requests } = await fakeKiln(t, ({ line }) =>
      line.startsWith("GET") ? [200, vmDocument(disks)] : [201, SNAPSHOT],
    );
    const directory = join(await newDirectory(t), "snapshot");
    const options = { changesSince: "s1", withDisks: true };
    assert.equal((await client.snapshot("web", directory, options)).id, "s2");
    const expected = ["changed-pages", "disk-a", "disk-c", "memory", "state"];
    assert.deepEqual(await names(directory), expected);
    assert.equal(await readFile(join(directory, "disk-c"), "utf8"), "file 4");
    assert.equal((await stat(directory)).mode & 0o777, 0o700);
    assert.deepEqual(requests[1]?.body, {
      state: { fd: 0 },
      memory: { fd: 1 },
      incremental: { parent: "s1", changed_pages: { fd: 2 } },
      disks: { a: { fd: 3 }, c: { fd: 4 } },
    });
  });

  test("a snapshot can be a stream", async (t) => {
    const { client, requests } = await fakeKiln(t, ({ line }) =>
      line.startsWith("GET") ? [200, vmDocument(disks)] : [200, "content"],
    );
    const stream = await client.streamSnapshot("web", { changesSince: "s1" });
    assert.equal((await stream.toArray()).join(""), "content");
    assert.deepEqual(requests[1]?.body, { stream: { parent: "s1", disks: ["c"] } });
  });

  test("a stream that ends early is an error", async (t) => {
    const { client } = await fakeKiln(t, ({ line }) =>
      line.startsWith("GET")
        ? [200, vmDocument()]
        : "HTTP/1.1 200 X\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n",
    );
    const stream = await client.streamSnapshot("web");
    await assert.rejects(stream.toArray());
  });

  test("too many disks are refused before their files are created", async (t) => {
    const disk = { id: "disk0", path: "/root", temporary_overlay: "/nothing" };
    const { client } = await fakeKiln(t, () => [200, vmDocument(Array(253).fill(disk))]);
    // The first attempt to create a file would fail.
    await assert.rejects(client.snapshot("web", "/nothing/snapshot"), /at most 253 fit/);
    await assert.rejects(client.fork("web", []), /at most 253 fit/);
  });

  test("a disk ID that is no file name is refused", async (t) => {
    for (const id of ["", "/../../other", "a/b", "a\0b", "a".repeat(201)]) {
      const disk = { id, path: "/a", temporary_overlay: "/tmp" };
      const { client } = await fakeKiln(t, () => [200, vmDocument([disk])]);
      // The directory cannot be created, so an attempt would fail with another error.
      await assert.rejects(client.snapshot("web", "/nothing/snapshot"), InvalidResponseError);
    }
  });

  test("a failed snapshot leaves no files", async (t) => {
    const directory = await newDirectory(t);
    const astray = [{ id: "a/../../b", path: "/a", temporary_overlay: "/tmp" }];
    for (const [disks, expected] of [
      [[], ProblemError],
      [astray, InvalidResponseError],
    ] as const) {
      const { client } = await fakeKiln(t, ({ line }) =>
        line.startsWith("GET") ? [200, vmDocument([...disks])] : [404, NOT_FOUND],
      );
      await assert.rejects(client.snapshot("web", join(directory, "snapshot")), expected);
      assert.deepEqual(await names(directory), []);
    }
  });

  test("a cancelled snapshot leaves no files", async (t) => {
    const directory = await newDirectory(t);
    const controller = new AbortController();
    const reason = new Error("enough");
    const { client } = await fakeKiln(t, ({ line }) => {
      if (line.startsWith("GET")) {
        return [200, vmDocument([])];
      }
      controller.abort(reason);
      return [404, NOT_FOUND];
    });
    const { signal } = controller;
    await assert.rejects(client.snapshot("web", join(directory, "snapshot"), { signal }), reason);
    assert.deepEqual(await names(directory), []);
  });

  test("a dump is a new private file", async (t) => {
    const answers: Answer[] = [
      [201, { kernel: "6.18.53" }],
      [404, NOT_FOUND],
    ];
    const { client, requests } = await fakeKiln(t, () => answers.shift() ?? [404, NOT_FOUND]);
    const directory = await newDirectory(t);
    const path = join(directory, "web.core");
    assert.equal((await client.createDump("web", path)).kernel, "6.18.53");
    assert.deepEqual(requests[0]?.body, { file: { fd: 0 } });
    assert.equal(await readFile(path, "utf8"), "file 0");
    assert.equal((await stat(path)).mode & 0o777, 0o600);
    await assert.rejects(client.createDump("web", path), { code: "EEXIST" });
    await assert.rejects(client.createDump("web", join(directory, "other")), ProblemError);
    assert.deepEqual(await names(directory), ["web.core"]);
  });

  test("the notes of a dump are read once", async (t) => {
    const [entries, notesSize] = [1000, 1 << 20];
    const header = Buffer.alloc(64);
    header.write("\x7fELF", "latin1");
    header.writeUInt16LE(entries, 56);
    const entry = Buffer.alloc(56);
    entry.writeUInt32LE(4, 0);
    entry.writeBigUInt64LE(BigInt(header.length + entries * entry.length), 8);
    entry.writeBigUInt64LE(BigInt(notesSize), 32);
    const dump = Buffer.concat([header, ...Array(entries).fill(entry), Buffer.alloc(notesSize)]);
    const file = await open(join(await newDirectory(t), "dump"), "w+");
    t.after(() => file.close());
    const read = t.mock.method(file, "read");
    await storeDump(Readable.from([dump]), file);
    const results = await Promise.all(read.mock.calls.map(({ result }) => result));
    const total = results.reduce((sum, result) => sum + (result?.bytesRead ?? 0), 0);
    assert(total < 32 << 20, `${total} bytes were read`);
  });

  test("a working set is added to its snapshot", async (t) => {
    const directory = await newDirectory(t);
    const answers: Answer[] = [
      [200, { snapshot: "s1", read_size: "4KiB", written_size: "8KiB" }],
      [404, NOT_FOUND],
    ];
    const { client, requests } = await fakeKiln(t, () => answers.shift() ?? "");
    const state = join(directory, "state");
    await writeFile(state, '{"kiln_snapshot":1,"id":"s1"}\n{}\n');
    const other = join(await newDirectory(t), "other");
    await writeFile(other, "unrelated");
    await symlink(other, join(directory, "working-set.unfinished"));
    assert.equal((await client.recordWorkingSet("web", directory)).written_size, "8KiB");
    assert.equal(await readFile(other, "utf8"), "unrelated");
    assert.deepEqual(requests[0]?.body, { snapshot: "s1", file: { fd: 0 } });
    await assert.rejects(client.recordWorkingSet("web", directory), ProblemError);
    assert.deepEqual(await names(directory), ["state", "working-set"]);
    for (const content of ["{}\n", "", "\u0000"]) {
      await writeFile(state, content);
      const expected = /is not the state of a snapshot/;
      await assert.rejects(client.recordWorkingSet("web", directory), expected);
    }
  });

  test("a working set is never that of a concurrent recording", async (t) => {
    const directory = await newDirectory(t);
    await writeFile(join(directory, "state"), '{"kiln_snapshot":1,"id":"s1"}\n{}\n');
    const unfinished = join(directory, "working-set.unfinished");
    const answers: Answer[] = [
      [200, { snapshot: "s1", read_size: "4KiB", written_size: "8KiB" }],
      [404, NOT_FOUND],
    ];
    for (const answer of answers) {
      const { client } = await fakeKiln(t, async () => {
        // Another program begins, and has not written everything yet.
        await rm(unfinished);
        await writeFile(unfinished, "incomplete");
        return answer;
      });
      await assert.rejects(client.recordWorkingSet("web", directory), KilnError);
      assert.deepEqual(await names(directory), ["state", "working-set.unfinished"]);
    }
  });
});

describe("devices", () => {
  test("a disk is added with its files", async (t) => {
    const directory = await newDirectory(t);
    const path = (name: string) => join(directory, name);
    await writeFile(path("image"), "image");
    const { client, requests } = await fakeKiln(t, () => [
      201,
      vmDocument([{ id: "disk0", path: "/root" }]),
    ]);
    const disk = { path: path("image"), overlay: path("overlay") };
    await client.addDisk("web", disk);
    assert.equal(requests[1]?.line, "PUT /v1/vms/web/disks/disk1");
    assert.deepEqual(requests[1]?.body, {
      disk: { id: "disk1", ...disk },
      image: { fd: 0 },
      overlay: { writable: { fd: 1 }, readable: { fd: 2 } },
    });
    // The fake process writes into each file that it can write to.
    assert.equal(await readFile(path("overlay"), "utf8"), "file 1");
    assert.equal(await readFile(path("image"), "utf8"), "image");
    // The next VM continues with the earlier overlay.
    await client.addDisk("web", { id: "data", ...disk });
    assert.deepEqual(await names(directory), ["image", "overlay"]);
  });

  test("the relay connects to the server of a disk", async (t) => {
    const directory = await newDirectory(t);
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    const path = join(directory, "server");
    const overlay = join(directory, "overlay");
    const disk = { id: "data", path, overlay, server: { image: "debian" } };
    // The stand-in for the relay fails like the real one if the socket does not exist.
    await assert.rejects(client.addDisk("web", disk), DiskServerError);
    assert.deepEqual(await names(directory), []);
    await writeFile(path, "");
    await client.addDisk("web", disk);
    assert.equal(requests.length, 1);
    assert.deepEqual(requests[0]?.body, {
      disk,
      image: { fd: 0 },
      server_directory: { fd: 1 },
      overlay: { writable: { fd: 2 }, readable: { fd: 3 } },
    });
  });

  const isLinux = process.platform === "linux";
  test("the files of a disk bypass the page cache", { skip: !isLinux }, async (t) => {
    const directory = await newDirectory(t);
    const path = join(directory, "image");
    await writeFile(path, "image");
    for (const place of [{ overlay: join(directory, "o") }, { temporary_overlay: directory }]) {
      for (const direct_io of [true, false]) {
        const device = new NewDevice();
        try {
          await device.disk({ path, ...place, direct_io });
          const files = device.files.map(async (file) => {
            const { descriptor } = file as { descriptor: number };
            const status = await readFile(`/proc/self/fdinfo/${descriptor}`, "utf8");
            const flags = Number.parseInt(/^flags:\s*([0-7]+)$/m.exec(status)?.[1] ?? "", 8);
            return (flags & constants.O_DIRECT) !== 0;
          });
          assert.deepEqual(await Promise.all(files), [direct_io, direct_io, direct_io]);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "EINVAL") {
            return t.skip("the file system does not support direct I/O");
          }
          throw error;
        } finally {
          await device.close();
        }
      }
    }
  });

  test("a merged layer is sent as a file", async (t) => {
    const merged = join(await newDirectory(t), "merged");
    await writeFile(merged, "layer");
    const { client, requests } = await fakeKiln(t, () => [200, vmDocument()]);
    await client.useMergedLayer("web", "data", 3, merged);
    // The first request reads the spec of the disk.
    assert.equal(requests[1]?.line, "PUT /v1/vms/web/disks/data/merged-layer");
    assert.deepEqual(requests[1]?.body, { count: 3, path: merged, layer: { fd: 0 } });
    // The fake process writes into each file that it can write to.
    assert.equal(await readFile(merged, "utf8"), "layer");
  });

  test("layers without a path are merged into a new file", async (t) => {
    const answers: Answer[] = [
      [201, { listed: 1, unlisted: 2 }],
      [201, { listed: 1, unlisted: 0 }],
    ];
    const { client, requests } = await fakeKiln(t, () => answers.shift() ?? [404, NOT_FOUND]);
    const directory = await newDirectory(t);
    const merged = join(directory, "merged");
    const counts = await client.mergeUnlistedLayers("web", "data", merged);
    assert.deepEqual(counts, { listed: 1, unlisted: 2 });
    assert.equal(requests[0]?.line, "POST /v1/vms/web/disks/data/unlisted-layers");
    assert.deepEqual(requests[0]?.body, { file: { fd: 0 } });
    assert.equal(await readFile(merged, "utf8"), "file 0");
    await assert.rejects(client.mergeUnlistedLayers("web", "data", merged), { code: "EEXIST" });
    // Neither an empty result nor a failure leaves a file.
    const other = join(directory, "other");
    assert.equal((await client.mergeUnlistedLayers("web", "data", other)).unlisted, 0);
    await assert.rejects(client.mergeUnlistedLayers("web", "data", other), ProblemError);
    assert.deepEqual(await names(directory), ["merged"]);
  });

  test("a refused disk leaves no overlay", async (t) => {
    const directory = await newDirectory(t);
    const image = join(directory, "image");
    await writeFile(image, "");
    const disk = { id: "data", path: image, overlay: join(directory, "overlay") };
    const { client } = await fakeKiln(t, () => {
      // Unlike the stand-in, a real process writes nothing to the files of a refused disk.
      truncateSync(disk.overlay);
      return [404, NOT_FOUND];
    });
    await assert.rejects(client.addDisk("web", disk), ProblemError);
    await assert.rejects(client.addDisk("web", { id: "data", path: directory }), TypeError);
    const divided = { id: "data", path: image, referenced_files: ["base.img"] };
    await assert.rejects(client.addDisk("web", divided), /a disk with referenced files/);
    assert.deepEqual(await names(directory), ["image"]);
  });

  test("a refused disk keeps the new overlay of another call", async (t) => {
    const directory = await newDirectory(t);
    const image = join(directory, "image");
    const overlay = join(directory, "overlay");
    await writeFile(image, "");
    const disk = { id: "data", path: image, overlay };
    const cases: [Answer, string[]][] = [
      [
        [201, vmDocument()],
        ["image", "overlay"],
      ],
      [[404, NOT_FOUND], ["image"]],
    ];
    for (const [answer, remaining] of cases) {
      const events = new EventEmitter();
      const arrival = once(events, "arrival");
      const release = once(events, "release");
      const { client: second } = await fakeKiln(t, async () => {
        events.emit("arrival");
        await release;
        return answer;
      });
      let adding: Promise<unknown> = Promise.resolve();
      const { client: first } = await fakeKiln(t, async () => {
        // The first call has created the overlay, and the second one opens it.
        adding = second.addDisk("web", disk).catch((error: unknown) => error);
        await arrival;
        // Unlike the stand-in, a real process writes nothing before it accepts a disk.
        truncateSync(overlay);
        return [404, NOT_FOUND];
      });
      await assert.rejects(first.addDisk("web", disk), ProblemError);
      assert.deepEqual(await names(directory), ["image", "overlay"]);
      events.emit("release");
      assert.equal((await adding) instanceof ProblemError, remaining.length === 1);
      assert.deepEqual(await names(directory), remaining);
      await rm(overlay, { force: true });
    }
  });

  test("a disk without a request leaves no overlay", async (t) => {
    const directory = await newDirectory(t);
    const image = join(directory, "image");
    await writeFile(image, "");
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    const disk = { id: "data", path: image, overlay: join(directory, "overlay") };
    const signal = AbortSignal.abort();
    await assert.rejects(client.addDisk("web", disk, { signal }), { name: "AbortError" });
    assert.deepEqual(await names(directory), ["image"]);
    const withoutRelay = new Client("/socket", { command: ["/nothing"] });
    await assert.rejects(withoutRelay.addDisk("web", disk), /cannot start \/nothing/);
    assert.deepEqual(await names(directory), ["image"]);
    assert.deepEqual(requests, []);
  });

  test("a disk that is aborted before its request leaves no overlay", async (t) => {
    const directory = await newDirectory(t);
    const image = join(directory, "image");
    await writeFile(image, "");
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    const { client: waiting, untilItStarts } = await withEndlessRelay(t, client);
    const cancellation = new AbortController();
    const { signal } = cancellation;
    const disk = { id: "data", path: image, overlay: join(directory, "overlay") };
    const added = waiting.addDisk("web", disk, { signal });
    untilItStarts().then(() => cancellation.abort());
    await assert.rejects(added, { name: "AbortError" });
    assert.deepEqual(await names(directory), ["image"]);
    assert.deepEqual(requests, []);
  });

  test("an open network is added", async (t) => {
    const device = await open(join(await newDirectory(t), "tap"), "w");
    t.after(() => device.close());
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    const files = [device.fd, device.fd];
    const backend = { device: device.fd, otherQueues: [device.fd], vhost: files, mtu: 9000 };
    await client.addNetwork("web", { id: "lan", queues: 2, vhost: true }, { backend });
    assert.equal(requests[0]?.line, "PUT /v1/vms/web/networks/lan");
    assert.deepEqual(requests[0]?.body, {
      network: { id: "lan", queues: 2, vhost: true },
      device: { fd: 0 },
      other_queues: [{ fd: 1 }],
      vhost: [{ fd: 2 }, { fd: 3 }],
      mtu: 9000,
    });
    await assert.rejects(client.addNetwork("web", { id: "lan" }), TypeError);
    const card = { id: "lan", backend: "automatic" } as const;
    await client.addNetwork("web", card);
    assert.deepEqual(requests[1]?.body, {
      network: card,
      device: { fd: 0 },
      rules: { fd: 1 },
      mtu: 1500,
      address: "10.1.2.3",
    });
  });

  test("the files of a network are closed after the request", async (t) => {
    const device = await open(join(await newDirectory(t), "tap"), "w");
    t.after(() => device.close());
    const answers: Answer[] = [
      [201, vmDocument()],
      [404, NOT_FOUND],
    ];
    const { client, requests } = await fakeKiln(t, () => answers.shift() ?? "");
    const counts: number[] = [];
    // Only a host with vhost-net has files that this object opens itself.
    t.mock.method(NewDevice.prototype, "close", async () => {
      counts.push(requests.length);
    });
    const options = { backend: { device: device.fd, mtu: 1500 } };
    await client.addNetwork("web", { id: "lan" }, options);
    await assert.rejects(client.addNetwork("web", { id: "lan" }, options), ProblemError);
    assert.deepEqual(counts, [1, 2]);
  });

  test("the relay connects to the back end of a vhost-user device", async (t) => {
    const socket = join(await newDirectory(t), "socket");
    const { client, requests } = await fakeKiln(t, () => [200, vmDocument()]);
    // The stand-in for the relay fails like the real one if the socket does not exist.
    const missing = client.addVhostUser("web", { id: "disk", type: "block", socket });
    await assert.rejects(missing, BackEndError);
    await writeFile(socket, "");
    await client.addVhostUser("web", { type: "block", socket });
    assert.equal(requests[1]?.line, "PUT /v1/vms/web/vhost-user/vhost0");
    assert.deepEqual(requests[1]?.body, {
      vhost_user: { id: "vhost0", type: "block", socket },
      connection: { fd: 0 },
      directory: { fd: 1 },
    });
    await client.removeVhostUser("web", "vhost0");
    assert.equal(requests[2]?.line, "DELETE /v1/vms/web/vhost-user/vhost0");
  });

  test("a pmem device is added", async (t) => {
    const image = join(await newDirectory(t), "image");
    await writeFile(image, "image");
    const { client, requests } = await fakeKiln(t, () => [200, vmDocument()]);
    await client.addPmem("web", { path: image, read_only: true });
    assert.equal(requests[1]?.line, "PUT /v1/vms/web/pmem/pmem0");
    assert.deepEqual(requests[1]?.body, {
      pmem: { id: "pmem0", path: image, read_only: true },
      image: { fd: 0 },
    });
    await client.removePmem("web", "pmem0");
    assert.equal(requests[2]?.line, "DELETE /v1/vms/web/pmem/pmem0");
    const missing = { id: "tools", path: `${image}.none` };
    await assert.rejects(client.addPmem("web", missing), { code: "ENOENT" });
  });

  test("a shared directory is added", async (t) => {
    const directory = await newDirectory(t);
    const { client, requests } = await fakeKiln(t, () => [200, vmDocument()]);
    await client.addShare("web", { path: directory, read_only: true });
    assert.equal(requests[1]?.line, "PUT /v1/vms/web/shares/share0");
    assert.deepEqual(requests[1]?.body, {
      share: { tag: "share0", path: directory, read_only: true },
      directory: { fd: 0 },
    });
    await client.removeShare("web", "share0");
    assert.equal(requests[2]?.line, "DELETE /v1/vms/web/shares/share0");
    const missing = { tag: "src", path: join(directory, "none") };
    await assert.rejects(client.addShare("web", missing), { code: "ENOENT" });
  });

  test("the files of a PCI device of the host are found", async (t) => {
    const root = await newDirectory(t);
    const device = join(root, "sys/bus/pci/devices/0000:01:00.0");
    await assert.rejects(findVfioFiles("01:00.0", root), /has no PCI device/);
    await mkdir(device, { recursive: true });
    await assert.rejects(findVfioFiles("01:00.0", root), /is not bound/);
    await symlink("../vfio-pci", join(device, "driver"));
    await assert.rejects(findVfioFiles("01:00.0", root), /has no IOMMU group/);
    await symlink("../groups/7", join(device, "iommu_group"));
    await mkdir(join(device, "vfio-dev/vfio3"), { recursive: true });
    const files = join(root, "dev/vfio");
    assert.deepEqual(await findVfioFiles("0000:01:00.0", root), {
      device: join(files, "7"),
      memory: join(files, "vfio"),
      group: 7,
    });
    await mkdir(join(files, "devices/vfio3"), { recursive: true });
    await mkdir(join(root, "dev/iommu"));
    assert.deepEqual(await findVfioFiles("01:00.0", root), {
      device: join(files, "devices/vfio3"),
      memory: join(root, "dev/iommu"),
    });
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    const absent = { id: "nic", address: "ffff:ff:1f.7" };
    await assert.rejects(client.addHostDevice("web", absent), /has no PCI device/);
    assert.equal(requests.length, 0);
  });

  test("a PCI address has one canonical text", async (t) => {
    const root = await newDirectory(t);
    for (const [text, canonical] of [
      ["0000:01:00.0", "0000:01:00.0"],
      ["01:00.0", "0000:01:00.0"],
      ["00000000:01:00.0", "0000:01:00.0"],
      ["0000:C1:1F.7", "0000:c1:1f.7"],
      ["10000:e1:00.0", "10000:e1:00.0"],
    ] as const) {
      await mkdir(join(root, "sys/bus/pci/devices", canonical), { recursive: true });
      // The device exists, but has no driver. The file system of macOS ignores the case, but the
      // error contains the address.
      const message = `the PCI device ${canonical} is not bound to vfio-pci`;
      await assert.rejects(findVfioFiles(text, root), { message });
    }
    const invalid = ["", "01:00", "1:00.0", "01:20.0", "01:00.8", "+1:00.0", "000:01:00.0"];
    invalid.push("0000:01:00.00", "0:0000:01:00.0", "0000:01:00.0/../../x", "eth0");
    for (const text of invalid) {
      await assert.rejects(findVfioFiles(text, root), RangeError, text);
    }
  });

  test("a new VM and a restored VM get new networks", async (t) => {
    const kernel = await open(join(await newDirectory(t), "kernel"), "w");
    t.after(() => kernel.close());
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    const spec: VmSpec = {
      boot: { kernel: `/dev/fd/${kernel.fd}` },
      networks: [{ id: "lan", backend: "automatic" }],
    };
    const networks = { lan: { create: true } } as const;
    await client.run(spec, { networks });
    const network = { mtu: 1500, address: "10.1.2.3", other_queues: [] };
    // The numbers are in the same order as the files.
    const files = { device: { fd: kernel.fd + 1 }, rules: { fd: kernel.fd + 2 } };
    assert.deepEqual(requests[0]?.body, {
      spec,
      start: true,
      networks: { lan: { ...network, ...files } },
    });
    await client.restore("/snapshot", { networks });
    const restored = requests[1]?.body as { networks: unknown };
    const first = { device: { fd: 0 }, rules: { fd: 1 } };
    assert.deepEqual(restored.networks, { lan: { ...network, ...first } });
  });

  test("a removal waits for the guest", async (t) => {
    let count = 0;
    const { client, requests } = await fakeKiln(t, () => {
      count += 1;
      return [200, vmDocument(count < 3 ? [{ id: "data", path: "/data" }] : [])];
    });
    await client.removeDisk("web", "data");
    const lines = requests.map(({ line }) => line);
    const get = "GET /v1/vms/web";
    assert.deepEqual(lines, ["DELETE /v1/vms/web/disks/data", get, get]);
    count = Number.NEGATIVE_INFINITY;
    const signal = AbortSignal.timeout(50);
    await assert.rejects(client.removeDisk("web", "data", { signal }), { name: "TimeoutError" });
  });

  test("a removal reports lost writes", async (t) => {
    const problem = { code: "KILN-E0104", title: "t", status: 507, type: "u", detail: "full" };
    const vm = { ...vmDocument([]), lost_writes: { data: problem } };
    const { client } = await fakeKiln(t, () => [200, vm]);
    const code = ErrorCode.HostExhausted;
    await assert.rejects(client.removeDisk("web", "data"), { name: "ProblemError", code });
    // A tag and the ID of a disk can be the same.
    await client.removeShare("web", "data");
    await client.removeDisk("web", "other");
  });
});

describe("forks", () => {
  /** Returns a client whose VM has a persistent and a temporary overlay in a directory. */
  async function forkable(t: TestContext, answer: (vm: object) => Answer) {
    const directory = await newDirectory(t);
    await writeFile(join(directory, "web.o.1"), overlayHeader());
    const vm = vmDocument([
      { id: "disk0", path: "/root", overlay: join(directory, "web.o.1") },
      { id: "disk1", path: "/data", temporary_overlay: directory },
    ]);
    const kiln = await fakeKiln(t, ({ line }) =>
      line.startsWith("GET") ? [200, vm] : line.startsWith("DELETE") ? "" : answer(vm),
    );
    return { ...kiln, directory, path: (name: string) => join(directory, name) };
  }

  test("children get sockets and overlays", async (t) => {
    const children = [
      { name: "a", process: { id: 8 } },
      { name: "b", problem: { ...NOT_FOUND, code: "KILN-E0104" } },
    ];
    const { client, requests, directory, path } = await forkable(t, (vm) => [
      201,
      { vm, children },
    ]);
    const device = await open(path("tap"), "w+");
    t.after(() => device.close());
    const file = device.fd;
    const forks = await client.fork(
      "web",
      [
        {
          name: "a",
          socket: path("a.s"),
          vsock: path("a.v"),
          stdout: file,
          networks: { net0: { device: file, otherQueues: [file], vhost: [file, file], mtu: 1500 } },
        },
        {
          name: "b",
          socket: path("b.s"),
          vsock: path("b.v"),
          cid: 9,
          disks: { disk0: { path: path("b.o") } },
        },
      ],
      { paused: true },
    );
    const [first, second] = forks.children;
    assert.deepEqual([first?.process, first?.error], [{ id: 8 }, undefined]);
    assert.equal(first?.client.socket, path("a.s"));
    assert.equal(second?.error?.code, "KILN-E0104");
    // The VM kept its overlay, and child b does not exist.
    assert.deepEqual(await names(directory), ["a.s", "a.v", "tap", "web.o.1", "web.o.3"]);

    const body = requests[1]?.body;
    assert.equal(body.start, false);
    const [a, b] = body.children;
    assert.equal(body.disks.disk0.overlay, path("web.o.2"));
    assert.equal(body.disks.disk1.temporary_overlay, directory);
    assert.equal(a.disks.disk0.overlay, path("web.o.3"));
    assert.equal(a.networks.net0.mtu, 1500);
    const { device: firstQueue, other_queues, vhost } = a.networks.net0;
    const later = [1, 2, 3].map((offset) => ({ fd: firstQueue.fd + offset }));
    assert.deepEqual([...other_queues, ...vhost], later);
    assert.deepEqual([b.vsock.socket, b.vsock.cid], [path("b.v"), 9]);
    assert.equal(b.disks.disk0.overlay, path("b.o"));
    // Only one of the two descriptors can be written to.
    const { writable, readable } = a.disks.disk0;
    assert.equal(await readFile(path("web.o.3"), "utf8"), `file ${writable.fd}`);
    assert.notEqual(writable.fd, readable.fd);
  });

  test("an old process gets no files of vhost-net", async () => {
    const networks = [{ id: "net0", tap: "tap0", vhost: true }];
    const vm = vmDocument([]) as { spec: object };
    const parent = { ...vm, spec: { ...vm.spec, networks } } as unknown as Vm;
    for (const [api, accepts] of [
      ["1.3", false],
      ["1.4", true],
      ["1.10", true],
      ["", false],
    ] as const) {
      const { spec } = await withoutUnacceptedVhost(parent, async () => ({ api }) as Version);
      assert.equal(spec.networks?.[0]?.vhost, accepts, api);
    }
    const plain = { spec: {} } as Vm;
    const unexpected = () => Promise.reject(new Error("no card has vhost"));
    assert.equal(await withoutUnacceptedVhost(plain, unexpected), plain);
  });

  test("a fork asks for the version if a card has vhost", async (t) => {
    const directory = await newDirectory(t);
    const device = await open(join(directory, "tap"), "w+");
    t.after(() => device.close());
    const networks = { net0: { device: device.fd, mtu: 1500 } };
    const child = { name: "a", socket: join(directory, "a.s"), networks };
    for (const vhost of [false, true]) {
      const vm = vmDocument();
      const spec = { ...vm.spec, networks: [{ id: "net0", tap: "tap0", vhost }] };
      const { client, requests } = await fakeKiln(t, ({ line }) => {
        if (line === "GET /v1/version") {
          const snapshot_format = { writes: 3, reads: [3] };
          return [200, { version: "1.0.1", api: "1.3", features: [], snapshot_format }];
        }
        return line.startsWith("GET") ? [200, { ...vm, spec }] : [404, NOT_FOUND];
      });
      await assert.rejects(client.fork("web", [child]), ProblemError);
      const lines = requests.map(({ line }) => line);
      assert.equal(lines.includes("GET /v1/version"), vhost, lines.join());
    }
  });

  test("a fork needs a place for the overlay of a passed one", async (t) => {
    const directory = await newDirectory(t);
    for (const field of ["overlay", "temporary_overlay"]) {
      const vm = vmDocument([{ id: "disk0", path: "/root", [field]: "/dev/fd/5" }]);
      const { client } = await fakeKiln(t, () => [200, vm]);
      const child: Child = { name: "a", socket: join(directory, "a.s") };
      await assert.rejects(client.fork("web", [child]), /location of a new one/);
    }
    assert.deepEqual(await names(directory), []);
  });

  test("a fork creates no file beside one that is no overlay", async (t) => {
    const directory = await newDirectory(t);
    const path = (name: string) => join(directory, name);
    const [fields, state] = [overlayHeader(1), overlayHeader()];
    fields[64] = 8;
    state[12] = 4;
    const contents = {
      empty: "",
      short: overlayHeader().subarray(0, 4095),
      text: "[Unit]\n".repeat(1000),
      version: overlayHeader(3),
      fields,
      state,
    };
    for (const [name, content] of Object.entries(contents)) {
      await writeFile(path(name), content);
    }
    execFileSync("mkfifo", [path("pipe")]);
    const before = await names(directory);
    for (const name of [...Object.keys(contents), "pipe", "missing", ".", "a\0b"]) {
      const vm = vmDocument([{ id: "disk0", path: "/root", overlay: `${directory}/${name}` }]);
      const { client, requests } = await fakeKiln(t, () => [200, vm]);
      const fork = client.fork("web", [{ name: "a", socket: path("a.s") }]);
      await assert.rejects(fork, /specify the location of the new overlay/, name);
      assert.equal(requests.length, 1);
      assert.deepEqual(await names(directory), before);
    }
    for (const version of [1, 2]) {
      await writeFile(path("valid"), overlayHeader(version));
      await checkOverlay(path("valid"));
    }
  });

  test("a fork refuses an overlay for an unknown disk", async (t) => {
    const directory = await newDirectory(t);
    const vm = vmDocument([{ id: "plain", path: "/data" }]);
    const { client, requests } = await fakeKiln(t, () => [200, vm]);
    for (const disk of ["disk9", "plain"]) {
      const disks = { [disk]: { path: join(directory, "o") } };
      const child: Child = { name: "a", socket: join(directory, "a.s"), disks };
      const expected = new RegExp(`no disk ${disk} with an overlay`);
      await assert.rejects(client.fork("web", [child]), expected);
      await assert.rejects(client.fork("web", [], { overlays: disks }), expected);
    }
    assert.deepEqual(await names(directory), []);
    assert.deepEqual(new Set(requests.map(({ line }) => line)), new Set(["GET /v1/vms/web"]));
  });

  test("a child without a process has an error", async (t) => {
    const { client, path } = await forkable(t, (vm) => [201, { vm, children: [{ name: "a" }] }]);
    const child: Child = { name: "a", socket: path("a.s") };
    await assert.rejects(client.fork("web", [child]), InvalidResponseError);
  });

  test("the number of queues is limited", async (t) => {
    const directory = await newDirectory(t);
    const networks = [{ id: "net0", tap: "tap0", queues: 2 ** 32 }];
    const vm = { ...vmDocument(), spec: { networks } };
    const { client } = await fakeKiln(t, () => [200, vm]);
    const tap = { net0: { tap: "tap0" } };
    const child: Child = { name: "a", socket: join(directory, "a.s"), networks: tap };
    await assert.rejects(client.fork("web", [child]), /at most 253 fit/);
  });

  for (const limit of ["signal", "client"]) {
    test(`a fork by a busy parent keeps the empty overlays after the limit of the ${limit}`, async (t) => {
      const directory = await newDirectory(t);
      const path = (name: string) => join(directory, name);
      await writeFile(path("o"), overlayHeader());
      const vm = vmDocument([{ id: "disk0", path: "/root", overlay: path("o") }]);
      const timeout = new AbortController();
      // The parent responds neither to the fork nor to the question for its overlays.
      const { client, requests } = await fakeKiln(t, () => {
        if (requests.length === 1) {
          return [200, vm];
        }
        // The fake relay has written to the overlays.
        truncateSync(path("o.1"));
        truncateSync(path("a.o"));
        timeout.abort(new DOMException("the limit of the test", "TimeoutError"));
        return new Promise<never>(() => {});
      });
      const child: Child = {
        name: "a",
        socket: path("a.s"),
        disks: { disk0: { path: path("a.o") } },
      };
      const forked =
        limit === "signal"
          ? client.fork("web", [child], { signal: timeout.signal })
          : impatient(client.socket).fork("web", [child]);
      await assert.rejects(forked, { name: "TimeoutError" });
      // The parent may continue with this overlay.
      assert.deepEqual(await names(directory), ["o", "o.1"]);
    });
  }

  test("a child that responds late is deleted after a fork without a response", async (t) => {
    const directory = await newDirectory(t);
    const socket = join(directory, "a.s");
    let isDeleted = false;
    // A time limit could end before the relay has started.
    const aborting = new AbortController();
    const { client, requests } = await fakeKiln(t, async () => {
      if (requests.length !== 2) {
        return [200, vmDocument()];
      }
      aborting.abort();
      return new Promise<never>(() => {});
    });
    // The fake relay takes this socket in place of one of its own, as if it had passed it on.
    const server = createServer((connection) => {
      connection.on("data", async () => {
        await setTimeout(1000);
        isDeleted = connection.writable;
        connection.end("HTTP/1.1 204 X\r\n\r\n");
      });
    });
    await new Promise<void>((resolve) => server.listen(`${socket}.child`, resolve));
    t.after(() => server.close());
    const forked = client.fork("web", [{ name: "a", socket }], { signal: aborting.signal });
    await assert.rejects(forked, { name: "AbortError" });
    assert.ok(isDeleted);
  });

  /** Starts another VM at a path, and returns what it receives. */
  async function otherVm(t: TestContext, path: string): Promise<string[]> {
    const received: string[] = [];
    const server = createServer((connection) => {
      connection.on("error", () => {});
      connection.on("data", (request) => {
        received.push(request.toString());
        connection.end("HTTP/1.1 204 X\r\n\r\n");
      });
    });
    await new Promise<void>((resolve) => server.listen(path, resolve));
    t.after(() => server.close());
    return received;
  }

  test("a fork without a response leaves the new VM at a socket alone", async (t) => {
    const directory = await newDirectory(t);
    const path = (name: string) => join(directory, name);
    const received: string[][] = [];
    const { client, requests } = await fakeKiln(t, async () => {
      if (requests.length !== 2) {
        return [200, vmDocument()];
      }
      // The child does not exist after the fork, so another program can start a VM at its socket
      // before the cleanup.
      for (const name of ["a.s", "a.v"]) {
        await rm(path(name));
        received.push(await otherVm(t, path(name)));
      }
      return "";
    });
    const child: Child = { name: "a", socket: path("a.s"), vsock: path("a.v") };
    await assert.rejects(client.fork("web", [child]), ConnectionLostError);
    assert.deepEqual(await names(directory), ["a.s", "a.v"]);
    assert.deepEqual(received, [[], []]);
  });

  test("a fork that is aborted before its request keeps the child of a concurrent one", async (t) => {
    const directory = await newDirectory(t);
    const overlay = join(directory, "o");
    const socket = join(directory, "a.s");
    await writeFile(overlay, overlayHeader());
    const vm = vmDocument([{ id: "disk0", path: "/root", overlay }]);
    const { client } = await fakeKiln(t, () => [200, vm]);
    const { client: waiting, untilItStarts } = await withEndlessRelay(t, client);
    const cancellation = new AbortController();
    const { signal } = cancellation;
    const fork = waiting.fork("web", [{ name: "a", socket }], {
      signal,
    });
    const received = untilItStarts().then(async () => {
      // The other fork has created its socket after this one found the path free.
      const requests = await otherVm(t, socket);
      cancellation.abort();
      return requests;
    });
    await assert.rejects(fork, { name: "AbortError" });
    assert.deepEqual(await received, []);
    assert.deepEqual(await names(directory), ["a.s", "o"]);
  });

  test("a fork without a response keeps the layers of the parent", async (t) => {
    const directory = await newDirectory(t);
    const path = (name: string) => join(directory, name);
    const disk = { id: "disk0", path: "/root" };
    await writeFile(path("o"), overlayHeader());
    let vm = vmDocument([{ ...disk, overlay: path("o") }]);
    const { client } = await fakeKiln(t, ({ line }) => {
      if (line.startsWith("GET")) {
        return [200, vm];
      }
      if (line.startsWith("POST")) {
        // Another client forks the parent before the question for its overlays.
        vm = vmDocument([{ ...disk, overlay: path("o.9"), layers: [path("o"), path("o.1")] }]);
      }
      return "";
    });
    const child: Child = { name: "a", socket: path("a.s") };
    await assert.rejects(client.fork("web", [child]), ConnectionLostError);
    assert.deepEqual(await names(directory), ["o", "o.1"]);
  });

  test("a failed fork leaves no files", async (t) => {
    const attempts: [Answer, typeof ProblemError | typeof ConnectionLostError][] = [
      [[404, NOT_FOUND], ProblemError],
      ["", ConnectionLostError],
    ];
    for (const [answer, expected] of attempts) {
      const { client, directory, path } = await forkable(t, () => answer);
      const child: Child = { name: "a", socket: path("a.s"), vsock: path("a.v") };
      await assert.rejects(client.fork("web", [child]), expected);
      // The VM keeps the overlay that it reports.
      assert.deepEqual(await names(directory), ["web.o.1"]);
    }
  });

  test("a fork keeps the child of a concurrent one", async (t) => {
    const directory = await newDirectory(t);
    let start = () => {};
    const bothHaveBegun = new Promise<void>((resolve) => {
      start = resolve;
    });
    let finish = () => {};
    const oneHasFailed = new Promise<void>((resolve) => {
      finish = resolve;
    });
    const { client, requests } = await fakeKiln(t, async ({ line }) => {
      if (line.startsWith("GET")) {
        if (requests.length === 2) {
          start();
        }
        await bothHaveBegun;
        return [200, vmDocument()];
      }
      // Until its response, the relay of the first fork listens in place of the child.
      await oneHasFailed;
      return [201, { vm: vmDocument(), children: [{ name: "a", process: { id: 8 } }] }];
    });
    const fork = () => client.fork("web", [{ name: "a", socket: join(directory, "a.s") }]);
    const forks = [fork(), fork()];
    await assert.rejects(Promise.race(forks), /cannot listen on/);
    assert.deepEqual(await names(directory), ["a.s"]);
    finish();
    const results = await Promise.allSettled(forks);
    assert.deepEqual(results.map(({ status }) => status).sort(), ["fulfilled", "rejected"]);
  });

  test("a fork whose request was not sent leaves no files", async (t) => {
    const { client, requests, directory, path } = await forkable(t, () => "");
    const children = [
      { name: "a", socket: path("a.s") },
      { name: "b", socket: path("missing/b.s") },
    ];
    await assert.rejects(client.fork("web", children), /cannot listen on/);
    assert.deepEqual(await names(directory), ["web.o.1"]);
    assert.deepEqual(
      requests.map(({ line }) => line),
      ["GET /v1/vms/web"],
    );
  });

  test("an existing socket is not replaced", async (t) => {
    const { client, directory, path } = await forkable(t, () => "");
    const fork = (client: Client, ...sockets: string[]) =>
      client.fork(
        "web",
        sockets.map((name) => ({ name, socket: path(name) })),
      );
    await assert.rejects(fork(client, "a.s", "web.o.1"), /web\.o\.1 already exists/);
    assert.deepEqual(await names(directory), ["web.o.1"]);
    await assert.rejects(
      client.fork("web", [{ name: "a", socket: path("a.s"), networks: { n: { tap: "../x" } } }]),
      TypeError,
    );
    await mkdir(path("rest"));
    assert.deepEqual(await names(directory), ["rest", "web.o.1"]);
  });
});
