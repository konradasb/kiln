/**
 * The check of the path of a socket.
 *
 * A client can have more rights than the process that it talks to. For example, root controls a VM
 * whose process has a user of its own, and the socket is in a directory of this user. A symbolic link
 * there could lead to the socket of another process.
 *
 * Node.js reports neither the user of a process at a socket, nor can it open a file relative to a
 * directory. In contrast to the other SDKs, a client can thus not detect a process of another user
 * than the owner of the socket, or a path that changes during the check.
 */

import { lstatSync, readlinkSync } from "node:fs";
import { isAbsolute, join } from "node:path";

/** The maximum number of symbolic links in a path, which is that of Linux. */
const MAX_LINKS = 40;

/**
 * Checks that root or the current user controls each symbolic link in a path. Throws an error of the
 * system if the path does not exist, or one with the code `EACCES` for any other link.
 *
 * The calls are synchronous. They take about 30 µs for a path with 7 names (Apple M4).
 */
export function checkLinks(path: string): void {
  const current = process.geteuid?.();
  const isTrusted = (user: number) => user === 0 || user === current;
  let directory = isAbsolute(path) ? "/" : ".";
  let links = 0;
  const rest = stepsOf(path);
  for (let name = rest.shift(); name !== undefined; name = rest.shift()) {
    const file = join(directory, name);
    const { uid, isLink } = statusOf(file);
    if (!isLink) {
      directory = file;
      continue;
    }
    // The owner of the directory could replace the link after this check.
    for (const user of [uid, statusOf(directory).uid]) {
      if (!isTrusted(user)) {
        const reason = `a symbolic link that the user ${user} controls`;
        throw systemError("EACCES", `"${name}" in the path is ${reason}`);
      }
    }
    links += 1;
    if (links > MAX_LINKS) {
      throw systemError("ELOOP", "the path has too many symbolic links");
    }
    const target = readlinkSync(file);
    rest.unshift(...stepsOf(target));
    if (isAbsolute(target)) {
      directory = "/";
    }
  }
}

function statusOf(file: string): { uid: number; isLink: boolean } {
  const status = lstatSync(file);
  return { uid: status.uid, isLink: status.isSymbolicLink() };
}

/** Returns the names in a path. */
function stepsOf(path: string): string[] {
  return path.split("/").filter((step) => step !== "" && step !== ".");
}

function systemError(code: string, message: string): NodeJS.ErrnoException {
  return Object.assign(new Error(message), { code });
}
