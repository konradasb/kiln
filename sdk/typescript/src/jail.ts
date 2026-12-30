/** The confinement of a Kiln process. */

import { join, posix } from "node:path";

/**
 * The isolation of the process of a VM.
 *
 * A guest that escapes from its VM cannot access the host. The process sees only the files in the root
 * directory, and runs as an unprivileged user. All paths in its requests, such as those in a
 * {@link VmSpec}, are relative to the jail. The caller must place the files of the VM there, and make
 * writable files belong to the user. The files are not removed with the VM.
 */
export interface Jail {
  /** The directory that becomes the root of the file system. */
  root: string;
  /**
   * The user ID of the process. Each VM should have its own user, because processes of the same user
   * can access each other.
   */
  user: number;
  /** The group ID of the process. The default is the same number as the user ID. */
  group?: number;
  /** The path of the API socket in the jail. The default is `/run/api.sock`. */
  socket?: string;
  /** The network namespace to join, such as `/run/netns/web`. The default is a new, empty one. */
  networkNamespace?: string;
  /** The cgroup (version 2) to join, such as `kiln/web`. It is created if it does not exist. */
  controlGroup?: string;
  /** The limits of the cgroup by file name, such as `{"memory.max": "1G"}`. */
  controlGroupLimits?: Record<string, string>;
  /** The maximum number of open files of the process. */
  openFiles?: number;
  /** The maximum size of a file that the process writes to, such as `10GiB`. */
  fileSize?: string;
}

/**
 * Converts a path in the jail to a path on the host.
 *
 * Do not follow links in the jail after the VM has run. A guest that escaped from its VM can have
 * created links to locations outside the jail.
 */
export function pathInJail(jail: Jail, path: string): string {
  // The path cannot lead out of the root, as in the jail itself.
  return join(jail.root, posix.normalize(`/${path}`));
}

/** Returns the arguments of `kiln` that create a jail. */
export function jailArguments(jail: Jail): string[] {
  const { controlGroup, controlGroupLimits, networkNamespace, openFiles, fileSize } = jail;
  const user = jail.group === undefined ? `${jail.user}` : `${jail.user}:${jail.group}`;
  const limits = Object.entries(controlGroupLimits ?? {});
  // A path that begins with a hyphen would be an option if it were an argument of its own.
  return [
    ...["jail", `--root=${jail.root}`, "--user", user],
    `--socket=${jail.socket ?? "/run/api.sock"}`,
    ...(networkNamespace === undefined ? [] : [`--network-namespace=${networkNamespace}`]),
    ...(controlGroup === undefined ? [] : [`--cgroup=${controlGroup}`]),
    ...limits.flatMap(([file, limit]) => ["--cgroup-limit", `${file}=${limit}`]),
    ...(openFiles === undefined ? [] : ["--open-files", String(openFiles)]),
    ...(fileSize === undefined ? [] : ["--file-size", fileSize]),
  ];
}
