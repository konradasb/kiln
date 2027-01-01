/**
 * Tests with a real Kiln and real guests.
 *
 * They need KVM, and the files that `cargo xtask test` puts on a lab host.
 */

import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import {
  chmod,
  chown,
  copyFile,
  mkdir,
  mkdtemp,
  open,
  readFile,
  rm,
  stat,
  symlink,
  truncate,
  unlink,
  writeFile,
} from "node:fs/promises";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { buffer, text } from "node:stream/consumers";
import { type TestContext, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { promisify } from "node:util";

import {
  Agent,
  AgentError,
  type Child,
  Client,
  CopyTooLargeError,
  type DiskSpec,
  ErrorCode,
  type ForkedChild,
  GuestFileNotFoundError,
  type Jail,
  launch,
  launchInJail,
  NotConnectedError,
  OutputTooLargeError,
  ProblemError,
  type Process,
  parseSize,
  pathInJail,
  type VmSpec,
} from "kiln-vmm";

import * as guide from "./guide.js";

const LAB = process.env.KILN_LAB_DIRECTORY ?? "/var/lib/kiln-lab";
const COMMAND = [join(LAB, "programs/kiln")];
const PATIENCE_MS = 60_000;

const IS_AARCH64 = process.arch === "arm64";
const KERNEL = join(LAB, IS_AARCH64 ? "guest/Image-aarch64" : "guest/vmlinux-x86_64");
const ROOT_DISK = join(LAB, `guest/rootfs-${IS_AARCH64 ? "aarch64" : "x86_64"}.ext4`);

/** Is set in a copy of this program that has a network namespace of its own. */
const HAS_OWN_NETWORK = "KILN_TEST_HAS_OWN_NETWORK";

const START_AGENT =
  "busybox mount -t devtmpfs none /dev; busybox mkdir /dev/pts; " +
  "busybox mount -t devpts none /dev/pts; busybox mount -t proc none /proc; " +
  "busybox mount -t tmpfs none /tmp; echo READY; exec kiln-agent";

const START_SERVERS =
  "busybox ip link set lo up; busybox nc -lk -s 127.0.0.1 -p 7001 -e busybox wc -c & " +
  "busybox nc -lk -s 127.0.0.1 -p 7002 -e busybox cat & ";

const ECHO = "while read line; do echo got $line; done";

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
authority authority
sign host authority 1 extendedKeyUsage=serverAuth subjectAltName=IP:127.0.0.1
sign client authority 2 extendedKeyUsage=clientAuth
`;

const run = promisify(execFile);

/** The VMs of a test, with a directory for their files. */
class Lab {
  readonly directory: string;
  readonly #cleanups: (() => Promise<void>)[] = [];

  private constructor(directory: string) {
    this.directory = directory;
  }

  static async create(t: TestContext): Promise<Lab> {
    const directory = await mkdtemp(join(tmpdir(), "kiln-ts"));
    const lab = new Lab(directory);
    // The hooks of a test run in the order in which they were added, but the directory must go last.
    t.after(async () => {
      for (const cleanup of lab.#cleanups.reverse()) {
        await cleanup();
      }
      await rm(directory, { recursive: true });
    });
    return lab;
  }

  path(name: string): string {
    return join(this.directory, name);
  }

  /** Starts a process, which ends with the test. */
  async launch(name: string): Promise<Process> {
    const output = await open(this.path(`${name}.log`), "w");
    try {
      const vmm = await launch(this.path(`${name}.sock`), {
        command: COMMAND,
        timeoutMs: PATIENCE_MS,
        stdout: output.fd,
      });
      this.#cleanups.push(() => vmm.kill());
      return vmm;
    } finally {
      await output.close();
    }
  }

  spec(name: string, script = START_AGENT) {
    return {
      name,
      boot: {
        kernel: KERNEL,
        extra_arguments: `init=/bin/sh -- -c "${script}"`,
      },
      memory: { size: "128MiB" },
      disks: [{ path: ROOT_DISK, read_only: true }] as DiskSpec[],
      vsock: { socket: this.path(`${name}.vsock`) },
    } satisfies VmSpec;
  }

  async newDisk(name: string): Promise<DiskSpec> {
    await writeFile(this.path(name), "");
    await truncate(this.path(name), 16 << 20);
    return { path: this.path(name), overlay: this.path(`${name}.overlay`) };
  }

  agent(name: string): Agent {
    return new Agent(this.path(`${name}.vsock`), { patienceMs: PATIENCE_MS / 2 });
  }

  /** Runs a script in a guest, and returns its output. */
  async shell(name: string, script: string): Promise<string> {
    const options = { check: true, signal: AbortSignal.timeout(PATIENCE_MS) };
    return (await this.agent(name).run(["sh", "-c", script], options)).stdout;
  }

  /** Has `kiln expose` serve a VM over TCP. Returns a client, and the exit code to come. */
  async expose(name: string): Promise<{ remote: Client; address: string; exit: Promise<unknown> }> {
    await run("sh", ["-c", CREATE_CERTIFICATES], { cwd: this.directory });
    const [program = "", ...leading] = COMMAND;
    const exposed = spawn(
      program,
      [
        ...[...leading, "expose", "--socket", this.path(`${name}.sock`)],
        ...["--listen", "127.0.0.1:0", "--client-authority", this.path("authority.pem")],
        ...["--certificate", this.path("host.pem"), "--key", this.path("host.key")],
      ],
      { stdio: ["ignore", "pipe", "inherit"] },
    );
    const exit = new Promise((resolve) => exposed.once("exit", resolve));
    this.#cleanups.push(async () => {
      exposed.kill();
      await exit;
    });
    const [line] = await once(exposed.stdout.setEncoding("utf8"), "data");
    const address: string = line.trim();
    const credentials = {
      certificate: this.path("client.pem"),
      key: this.path("client.key"),
      hostAuthority: this.path("authority.pem"),
    };
    const remote = await Client.remote(address, credentials, { timeoutMs: PATIENCE_MS });
    return { remote, address, exit };
  }

  child(name: string): Child {
    return { name, socket: this.path(`${name}.sock`), vsock: this.path(`${name}.vsock`) };
  }

  /** Has a child end with the test. */
  keep(child: ForkedChild | undefined): ForkedChild {
    assert(child !== undefined);
    assert.equal(child.error, undefined);
    this.#cleanups.push(() => child.client.delete(child.name));
    return child;
  }
}

test("a VM has a lifecycle", async (t) => {
  const lab = await Lab.create(t);
  const vmm = await lab.launch("web");
  assert((await vmm.version()).features.includes("fork"));
  await assert.rejects(vmm.create({ boot: { kernel: "vmlinux" } }), (error) => {
    assert(error instanceof ProblemError);
    assert.equal(error.problem.status, 422);
    assert(error.problem.pointer);
    return true;
  });

  const vm = await vmm.create(lab.spec("web", "exec busybox sleep 1000"));
  assert.deepEqual([vm.state, vm.spec.disks?.[0]?.id], ["created", "disk0"]);
  assert.equal(vm.process.id, vmm.process.pid);
  assert.equal((await vmm.start("web")).state, "running");
  assert.equal((await vmm.pause("web")).state, "paused");
  assert.equal((await vmm.resume("web")).state, "running");
  assert.equal((await vmm.stop("web")).state, "stopped");
  assert.equal((await vmm.wait("web")).reason, "killed");

  // The events end with the VM, and so does its process.
  vmm.process.ref();
  const exit = new Promise((resolve) => vmm.process.once("exit", resolve));
  const types: string[] = [];
  for await (const event of vmm.events("web")) {
    types.push(event.type);
    if (event.type === "stopped") {
      await vmm.delete("web");
    }
  }
  assert.deepEqual(types, ["created", "started", "paused", "resumed", "stopped"]);
  assert.equal(await exit, 0);
  await assert.rejects(vmm.vms(), NotConnectedError);
});

test("the console reaches the guest", async (t) => {
  const lab = await Lab.create(t);
  const vmm = await lab.launch("web");
  await vmm.run(lab.spec("web", ECHO));
  await expectEcho(vmm, "web");
});

test("a debugger stops the guest", async (t) => {
  const lab = await Lab.create(t);
  const vmm = await lab.launch("web");
  await vmm.run(lab.spec("web"));
  await lab.agent("web").waitUntilReady();
  const connection = await vmm.debugger("web");
  await assert.rejects(
    vmm.debugger("web"),
    (error) => error instanceof ProblemError && error.code === ErrorCode.DebuggerAttached,
  );
  // The packet asks for the reason of the stop, which is a trap of the first vCPU.
  connection.write("$?#3f");
  const expected = "+$T05thread:1;";
  let reply = "";
  // Leaving the loop closes the connection.
  for await (const text of connection.setEncoding("utf8")) {
    reply += text;
    if (reply.length >= expected.length) {
      break;
    }
  }
  assert(reply.startsWith(expected), reply);
  // The guest continues without a debugger.
  await lab.shell("web", "true");
});

/** Waits until a guest answers what is typed. */
async function expectEcho(client: Client, name: string): Promise<void> {
  const console = await client.console(name);
  // Input is lost until the guest has a driver.
  const typing = setInterval(() => console.write("hello\n"), 100);
  try {
    let output = "";
    for await (const text of console.setEncoding("utf8")) {
      output += text;
      if (output.includes("got hello\r\n")) {
        return;
      }
    }
    assert.fail(output);
  } finally {
    clearInterval(typing);
  }
}

test("the agent of a VM on another host is reachable", async (t) => {
  const lab = await Lab.create(t);
  await lab.launch("web");
  const { remote } = await lab.expose("web");
  await remote.run(lab.spec("web"));
  const agent = remote.agent("web", { patienceMs: PATIENCE_MS / 2 });
  // More than the buffers of all sockets hold, in both directions at the same time.
  const input = Buffer.alloc(4 << 20, "0123456789");
  const { stdout } = await agent.run(["cat"], { input, encoding: "buffer" });
  assert(stdout.equals(input));
  await remote.delete("web");
});

test("a server in the guest is reachable", async (t) => {
  const lab = await Lab.create(t);
  await lab.launch("web");
  const { remote } = await lab.expose("web");
  await remote.run(lab.spec("web", START_SERVERS + START_AGENT));
  const input = Buffer.alloc(8 << 20, "0123456789");
  const options = { patienceMs: PATIENCE_MS / 2 };
  for (const agent of [new Agent(lab.path("web.vsock"), options), remote.agent("web", options)]) {
    const counted = await agent.connect(7001);
    counted.end(input);
    assert.equal(await text(counted), `${input.length}\n`);
    const echoed = await agent.connect(7002);
    echoed.end(input);
    assert((await buffer(echoed)).equals(input));
  }
});

test("a VM on another host is saved here", async (t) => {
  const lab = await Lab.create(t);
  await lab.launch("web");
  const { remote, exit } = await lab.expose("web");
  const spec = lab.spec("web", ECHO);
  await remote.run({ ...spec, memory: { ...spec.memory, track_changes: true } });
  await expectEcho(remote, "web");

  const full = await remote.snapshot("web", lab.path("full"));
  const later = await remote.snapshot("web", lab.path("later"), { changesSince: full.id });
  assert.equal(later.parent, full.id);
  const restored = await lab.launch("restored");
  await restored.restore(lab.path("later"), {
    parents: [lab.path("full")],
    overrides: { name: "restored", vsock: { socket: lab.path("restored.vsock") } },
  });
  await expectEcho(restored, "restored");

  await remote.delete("web");
  assert.equal(await exit, 0);
});

test("commands run in the guest", async (t) => {
  const lab = await Lab.create(t);
  await (await lab.launch("web")).run(lab.spec("web"));
  const agent = lab.agent("web");
  await agent.waitUntilReady();
  const script = "cat; echo $COLOR; pwd; echo oops >&2; exit 4";
  const options = { input: "input ", env: { COLOR: "blue" }, cwd: "/tmp" };
  const { exitCode, stdout, stderr } = await agent.run(["sh", "-c", script], options);
  assert.deepEqual([exitCode, stdout, stderr], [4, "input blue\n/tmp\n", "oops\n"]);
  await assert.rejects(agent.run(["nothing"]), GuestFileNotFoundError);
  // The command ends without reading its input.
  const large = { input: Buffer.alloc(10_000_000) };
  assert.equal((await agent.run(["true"], large)).exitCode, 0);
  const signal = AbortSignal.timeout(200);
  await assert.rejects(agent.run(["sleep", "1000"], { signal }), { name: "TimeoutError" });
  const endless = agent.run(["sh", "-c", "while true; do echo endless; done"]);
  await assert.rejects(endless, OutputTooLargeError);
  await using command = await agent.start(["sleep", "1000"]);
  await command.kill();
  assert.deepEqual(await command.wait(), { exitCode: null, signal: 15 });
});

test("a tree goes in and out", async (t) => {
  const lab = await Lab.create(t);
  await (await lab.launch("web")).run(lab.spec("web"));
  const site = lab.path("site");
  const large = Buffer.from("0123456789abcdef".repeat(100_000));
  await mkdir(join(site, "a"), { recursive: true });
  await writeFile(join(site, "a/large"), large);
  await chmod(join(site, "a/large"), 0o640);
  await symlink("a/large", join(site, "link"));
  await lab.agent("web").copyIn(site, "/tmp");
  const count = "busybox readlink /tmp/site/link; busybox wc -c < /tmp/site/link";
  assert.equal(await lab.shell("web", count), "a/large\n1600000\n");
  await lab.agent("web").writeFile("/tmp/site/a/large", "new", { mode: 0o600 });
  assert.equal(await lab.shell("web", "cat /tmp/site/a/large"), "new");
  await assert.rejects(lab.agent("web").writeFile("/tmp/site", ""), AgentError);
  await lab.agent("web").writeFile("/tmp/site/a/large", large, { mode: 0o640 });
  const tooLarge = lab.agent("web").copyOut("/tmp/site", lab.path("part"), { maxSize: 1_600_000 });
  await assert.rejects(tooLarge, CopyTooLargeError);
  const maxSize = 1_600_000 + 3 * 4096;
  await lab.agent("web").copyOut("/tmp/site", lab.path("copy"), { maxSize });
  assert(large.equals(await readFile(lab.path("copy/link"))));
  assert.equal((await stat(lab.path("copy/a/large"))).mode & 0o777, 0o640);
});

test("a VM runs in a jail", async (t) => {
  const lab = await Lab.create(t);
  const jail: Jail = { root: lab.path("jail"), user: 61_291 };
  await mkdir(jail.root);
  // Kiln creates the socket of the guest there.
  await chown(jail.root, jail.user, jail.user);
  const spec = lab.spec("web");
  await copyFile(spec.boot.kernel, pathInJail(jail, "/kernel"));
  await copyFile(ROOT_DISK, pathInJail(jail, "/disk"));
  spec.boot.kernel = "/kernel";
  spec.disks = [{ path: "/disk", read_only: true }];
  spec.vsock.socket = "/vsock.sock";
  const options = { command: COMMAND, timeoutMs: PATIENCE_MS, stdout: "ignore" } as const;
  await using vmm = await launchInJail(jail, options);
  assert.equal((await vmm.run(spec)).process.id, vmm.process.pid);
  assert.match(readFileSync(`/proc/${vmm.process.pid}/status`, "utf8"), /\nUid:\t61291\t61291\t/);
  const agent = new Agent(pathInJail(jail, "/vsock.sock"), { patienceMs: PATIENCE_MS / 2 });
  assert.equal((await agent.run(["echo", "there"])).stdout, "there\n");
});

test("a VM moves to another host", async (t) => {
  const lab = await Lab.create(t);
  const source = await lab.launch("web");
  await source.run(lab.spec("web"));
  await lab.shell("web", "echo web > /tmp/name");
  const destination = await lab.launch("moved");
  const { remote } = await lab.expose("moved");
  const overrides = (name: string) => ({ vsock: { socket: lab.path(`${name}.vsock`) } });
  const { stop } = await source.migrate("web", remote, { overrides: overrides("moved") });
  assert.equal(stop?.reason, "migrated");
  assert.equal(await lab.shell("moved", "cat /tmp/name"), "web\n");
  await source.delete("web");
  // The other way, the destination is a process on this host.
  const back = await lab.launch("back");
  await destination.migrate("web", back, { overrides: overrides("back"), maxPauseMs: 1000 });
  assert.equal(await lab.shell("back", "cat /tmp/name"), "web\n");
});

test("the guide works", async (t) => {
  const lab = await Lab.create(t);
  const run = lab.directory;
  const images = lab.path("images");
  await mkdir(images);
  await symlink(KERNEL, join(images, "vmlinux"));
  await symlink(ROOT_DISK, join(images, "rootfs.ext4"));
  await writeFile(lab.path("job.sh"), "echo done >/tmp/result\n");
  const path = process.env.PATH;
  process.env.PATH = `${join(LAB, "programs")}:${path}`;
  t.after(() => {
    process.env.PATH = path;
  });

  const spec = guide.describe(images, run);
  assert(spec.boot !== undefined);
  spec.boot.extra_arguments = lab.spec("web").boot.extra_arguments;
  const vmm = await guide.start(run, spec);
  t.after(() => vmm.kill());
  assert.match(await guide.runCommands(run, vmm), /^6\./);
  assert.equal(await readFile(lab.path("result"), "utf8"), "done\n");

  const copy = await guide.saveAndRestore(run, vmm);
  t.after(() => copy.kill());
  assert.equal(await lab.shell("copy", "cat /tmp/result"), "done\n");
  assert.deepEqual(await guide.fork(run, vmm), Array(3).fill("done\n"));
  assert.match(await guide.handleErrors(vmm), /other/);

  await lab.launch("moved");
  const { address, exit } = await lab.expose("moved");
  const destination = await guide.migrate(run, run, address, vmm);
  await destination.delete("web");
  assert.equal(await exit, 0);
});

test("a VM continues from snapshots", async (t) => {
  const lab = await Lab.create(t);
  const first = await lab.launch("web");
  const spec: VmSpec = lab.spec("web");
  spec.memory = { size: "128MiB", track_changes: true };
  spec.disks?.push(await lab.newDisk("data"));
  await first.run(spec);
  await lab.shell("web", "echo one > /tmp/count; echo one > /dev/vdb; sync");
  const full = await first.snapshot("web", lab.path("full"), { withDisks: true });
  await lab.shell("web", "echo two > /tmp/count");
  const later = { changesSince: full.id, withDisks: true };
  await first.snapshot("web", lab.path("later"), later);

  const read = "cat /tmp/count; busybox head -n 1 /dev/vdb";
  const overrides = (name: string) => ({
    name,
    vsock: { socket: lab.path(`${name}.vsock`) },
    disks: { disk1: { overlay: lab.path(`${name}.overlay`) } },
  });
  const one = await lab.launch("one");
  await one.restore(lab.path("full"), { overrides: overrides("one") });
  assert.equal(await lab.shell("one", read), "one\none\n");
  const workingSet = await one.recordWorkingSet("one", lab.path("full"));
  assert.equal(workingSet.snapshot, full.id);
  assert(parseSize(workingSet.read_size) > 0);

  const two = await lab.launch("two");
  const { state } = await two.restore(lab.path("later"), {
    parents: [lab.path("full")],
    load: "eager",
    paused: true,
    overrides: overrides("two"),
  });
  assert.equal(state, "paused");
  await two.resume("two");
  assert.equal(await lab.shell("two", read), "two\none\n");
});

test("a VM continues from a stream", async (t) => {
  const lab = await Lab.create(t);
  const first = await lab.launch("web");
  await first.run(lab.spec("web"));
  await lab.shell("web", "echo web > /tmp/name");
  await writeFile(lab.path("stream"), await first.streamSnapshot("web"));
  const second = await lab.launch("copy");
  // An open file of this process goes with the request.
  const stream = await open(lab.path("stream"));
  const overrides = { name: "copy", vsock: { socket: lab.path("copy.vsock") } };
  await second.restore(`/dev/fd/${stream.fd}`, { overrides });
  await stream.close();
  assert.equal(await lab.shell("copy", "cat /tmp/name"), "web\n");
});

test("a fork continues from the same moment", async (t) => {
  const lab = await Lab.create(t);
  const vmm = await lab.launch("web");
  const temporary = { path: (await lab.newDisk("temporary")).path };
  const spec: VmSpec = { ...lab.spec("web"), lifecycle: { forkable: true } };
  spec.disks?.push(await lab.newDisk("data"), {
    ...temporary,
    temporary_overlay: lab.directory,
  });
  await vmm.run(spec);
  const read = "cat /tmp/name; busybox head -n 1 /dev/vdb; busybox head -n 1 /dev/vdc";
  const write = (name: string) =>
    `echo ${name} > /tmp/name; echo ${name} > /dev/vdb; echo ${name} > /dev/vdc; sync`;
  await lab.shell("web", write("web"));

  const { vm, children } = await vmm.fork("web", [lab.child("a"), lab.child("b")]);
  const [first] = children.map((child) => lab.keep(child));
  assert.equal(vm.spec.disks?.[1]?.overlay, lab.path("data.overlay.1"));
  await lab.shell("a", write("a"));
  for (const [name, content] of [
    ["web", "web\n"],
    ["a", "a\n"],
    ["b", "web\n"],
  ] as const) {
    assert.equal(await lab.shell(name, read), content.repeat(3));
  }

  // A child can have children, and their files have other names.
  const again = await first?.client.fork("a", [lab.child("c")], { paused: true });
  const grandchild = lab.keep(again?.children[0]);
  const resumed = await grandchild.client.resume("c");
  assert.equal(resumed.spec.disks?.[1]?.layers?.length, 2);
  assert.equal(await lab.shell("c", read), "a\n".repeat(3));
});

test("an aborted fork leaves no child behind", async (t) => {
  const lab = await Lab.create(t);
  const vmm = await lab.launch("web");
  const spec: VmSpec = { ...lab.spec("web"), lifecycle: { forkable: true } };
  spec.disks?.push(await lab.newDisk("data"));
  await vmm.run(spec);
  await lab.agent("web").waitUntilReady();
  // The VM, and the server of its rings.
  const atStart = processesOf(lab.directory).length;
  const sockets = ["a.sock", "a.vsock", "b.sock", "b.vsock"].map((name) => lab.path(name));
  const client = new Client(vmm.socket, { command: COMMAND });
  let [aborted, completed] = [0, 0];
  // The duration of a fork depends on the load of the host.
  for (let patienceMs = 1; completed < 10; patienceMs += Math.ceil(patienceMs / 50)) {
    assert(patienceMs < PATIENCE_MS, `${aborted} were aborted, and ${completed} were not`);
    const signal = AbortSignal.timeout(patienceMs);
    try {
      const { children } = await client.fork("web", [lab.child("a"), lab.child("b")], { signal });
      for (const child of children) {
        await child.client.delete(child.name);
      }
      await Promise.all(sockets.map((socket) => unlink(socket)));
      completed += 1;
    } catch (error) {
      assert.equal((error as Error).name, "TimeoutError", String(error));
      aborted += 1;
      assert.deepEqual(sockets.filter(existsSync), []);
    }
  }
  assert(aborted > 0);
  const deadline = performance.now() + PATIENCE_MS;
  while (processesOf(lab.directory).length > atStart) {
    assert(performance.now() < deadline, String(processesOf(lab.directory)));
    await sleep(10);
  }
  await lab.shell("web", "true");
});

/** Returns the VMs of a test. A child has the arguments of the process of its parent. */
function processesOf(directory: string): string[] {
  return readdirSync("/proc").filter((name) => {
    try {
      return readFileSync(`/proc/${name}/cmdline`, "utf8").includes(directory);
    } catch {
      return false;
    }
  });
}

/** Repeats a test in a network namespace of its own. Returns whether this process has one. */
async function hasOwnNetwork(name: string): Promise<boolean> {
  if (process.env[HAS_OWN_NETWORK] !== undefined) {
    return true;
  }
  // The devices of a namespace are in /sys only after another mount.
  const script = 'mount -t sysfs sysfs /sys && exec "$@"';
  const again = [process.execPath, `--test-name-pattern=${name}`, process.argv[1] ?? ""];
  await run("unshare", ["--net", "--mount", "sh", "-c", script, "sh", ...again], {
    env: { ...process.env, [HAS_OWN_NETWORK]: "1" },
  }).catch((error) => assert.fail(`${error.stdout}${error.stderr}`));
  return false;
}

test("a fork gets a tap device", async (t) => {
  if (!(await hasOwnNetwork("a fork gets a tap device"))) {
    return;
  }
  for (const number of [0, 1]) {
    for (const command of [
      `tuntap add tap${number} mode tap vnet_hdr multi_queue`,
      `address add 10.9.${number}.1/24 dev tap${number}`,
      `link set tap${number} up`,
    ]) {
      await run("ip", command.split(" "));
    }
  }
  const lab = await Lab.create(t);
  const vmm = await lab.launch("web");
  await vmm.run({
    ...lab.spec("web"),
    lifecycle: { forkable: true },
    networks: [{ tap: "tap0", queues: 2 }],
  });
  const ping = (network: number) => `busybox ping -c 1 -W 5 10.9.${network}.1`;
  await lab.shell("web", "ip address add 10.9.0.2/24 dev eth0; ip link set eth0 up");
  assert.match(await lab.shell("web", ping(0)), /1 packets received/);

  const forkWith = (tap: string) =>
    vmm.fork("web", [{ ...lab.child("a"), networks: { net0: { tap } } }]);
  await assert.rejects(forkWith("nothing"), /tap device nothing/);
  await assert.rejects(forkWith("tap0"), /tap0 .*in use/);
  const child = lab.keep((await forkWith("tap1")).children[0]);
  await lab.shell("a", `ip address add 10.9.1.2/24 dev eth0; ${ping(1)}`);
  assert.equal((await child.client.vm("a")).spec.networks?.[0]?.tap, "tap1");
});

test("a fork gets a new network", async (t) => {
  if (!(await hasOwnNetwork("a fork gets a new network"))) {
    return;
  }
  const lab = await Lab.create(t);
  const vmm = await lab.launch("web");
  const parent = await vmm.run({
    ...lab.spec("web", `busybox nc -lk -p 7000 -e busybox echo HELLO & ${START_AGENT}`),
    lifecycle: { forkable: true },
    networks: [{ backend: "automatic", queues: 2 }],
  });
  await lab.shell("web", "true");
  const networks = { net0: { create: true } } as const;
  const { children } = await vmm.fork("web", [
    { ...lab.child("a"), networks },
    { ...lab.child("b"), networks },
  ]);
  const vms = [parent];
  for (const child of children) {
    vms.push(await lab.keep(child).client.vm(child.name));
  }
  const addresses = new Set(vms.map((vm) => vm.addresses?.net0 ?? ""));
  assert.equal(addresses.size, 3);
  for (const address of addresses) {
    await expectGreeting(address);
  }
});

/** Waits until the server in a guest greets a client on the host. */
async function expectGreeting(address: string): Promise<void> {
  const deadline = performance.now() + PATIENCE_MS;
  for (;;) {
    const connection = connect(7000, address);
    connection.setTimeout(1000, () => connection.destroy());
    const greeting = await connection.toArray().catch(() => []);
    if (greeting.join("") === "HELLO\n") {
      return;
    }
    assert(performance.now() < deadline, `no greeting from ${address}`);
    await sleep(10);
  }
}
