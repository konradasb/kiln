import assert from "node:assert/strict";
import { mkdir, realpath, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, type TestContext, test } from "node:test";

import { Client, NotConnectedError } from "../src/index.js";
import { checkLinks } from "../src/socket-path.js";
import { fakeKiln, newDirectory } from "./fakes.js";

/** Lets the files of the test belong to another user than the client. */
function actAsAnotherUser(t: TestContext): void {
  const { geteuid } = process;
  const user = geteuid?.() ?? 0;
  process.geteuid = () => user + 1;
  t.after(() => {
    process.geteuid = geteuid;
  });
}

/** Returns a directory whose path contains no links. */
async function directoryWithoutLinks(t: TestContext): Promise<string> {
  return realpath(await newDirectory(t));
}

describe("Socket paths", () => {
  test("links of other users are not followed", async (t) => {
    const files = await directoryWithoutLinks(t);
    const inner = join(files, "inner");
    await mkdir(inner);
    await writeFile(join(inner, "socket"), "");
    await symlink("inner/socket", join(files, "to-socket"));
    await symlink(inner, join(files, "to-directory"));
    await symlink("endless", join(files, "endless"));
    const links = ["to-socket", "to-directory/socket", "to-directory/../inner/socket"];
    for (const path of links) {
      checkLinks(join(files, path));
      checkLinks(`${files}/./${path}`);
    }
    assert.throws(() => checkLinks(join(files, "endless")), { code: "ELOOP" });
    assert.throws(() => checkLinks(join(files, "missing")), { code: "ENOENT" });

    actAsAnotherUser(t);
    checkLinks(join(inner, "socket"));
    checkLinks(`${inner}/../inner/./socket`);
    for (const path of ["to-socket", "to-directory/socket"]) {
      assert.throws(() => checkLinks(join(files, path)), { code: "EACCES" });
    }
  });

  test("a client checks the path of its socket", async (t) => {
    const { client } = await fakeKiln(t, () => [200, { vms: [] }]);
    const socket = await realpath(client.socket ?? "");
    const link = join(await directoryWithoutLinks(t), "link");
    await symlink(socket, link);
    assert.deepEqual(await new Client(link).vms(), []);
    actAsAnotherUser(t);
    assert.deepEqual(await new Client(socket).vms(), []);
    await assert.rejects(new Client(link).vms(), (error) => {
      assert(error instanceof NotConnectedError);
      assert.match(error.message, /symbolic link/);
      return true;
    });
  });
});
