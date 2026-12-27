//! Addresses inside the site. All of them are relative to the page that contains them, so the same
//! build works at the root of a host and below any path, such as `/kiln/`.

import { posix } from "node:path";

/**
 * Returns the relative address from one page to a page or a file.
 *
 * Both paths are relative to the root of the site. The path of a page is a directory with a
 * trailing slash, or the empty string for the main page.
 */
export function relativeAddress(fromPage: string, to: string): string {
  const [path = "", fragment] = to.split("#");
  const suffix = fragment === undefined ? "" : `#${fragment}`;
  if (path === fromPage && fragment !== undefined) return suffix;
  const relative = posix.relative(`/${fromPage}`, `/${path}`);
  if (relative === "") return `./${suffix}`;
  const isPage = path === "" || path.endsWith("/");
  return `${relative}${isPage ? "/" : ""}${suffix}`;
}
