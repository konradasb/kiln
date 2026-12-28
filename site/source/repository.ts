//! The repository that contains the site: its files, and their addresses on GitHub.

import { readFileSync, statSync } from "node:fs";
import { join } from "node:path";

/** The directory of the site. */
export const SITE_DIRECTORY: string = join(import.meta.dirname, "..");

/** The root of the repository. */
export const REPOSITORY_DIRECTORY: string = join(SITE_DIRECTORY, "..");

/** The directory of the built site. */
export const OUTPUT_DIRECTORY: string = join(SITE_DIRECTORY, "dist");

/** The address of the repository. */
export const REPOSITORY_URL = "https://github.com/konradasb/kiln";

/** The invitation to the Slack workspace. README.md and CONTRIBUTING.md contain it too. */
export const SLACK_URL =
  "https://join.slack.com/t/kilncommunity/shared_invite/zt-4m3kcboea-mf3Z6uUUmjODMKY8mU2g9w";

/** The release that users can download. */
export const LATEST_RELEASE = "1.0.1";

/** Reads a text file. The path is relative to the root of the repository. */
export function readRepositoryFile(path: string): string {
  return readFileSync(join(REPOSITORY_DIRECTORY, path), "utf8");
}

/** Returns what a path of the repository is, or `undefined` if it does not exist. */
export function kindOf(path: string): "file" | "directory" | undefined {
  const status = statSync(join(REPOSITORY_DIRECTORY, path), { throwIfNoEntry: false });
  if (status === undefined) return undefined;
  return status.isDirectory() ? "directory" : "file";
}

/** Returns the address of a file or a directory on GitHub. */
export function githubUrl(path: string, kind: "file" | "directory"): string {
  return `${REPOSITORY_URL}/${kind === "file" ? "blob" : "tree"}/main/${path}`;
}
