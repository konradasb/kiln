//! Serves the site on this computer, and builds it again after each change.
//!
//! The site is below the path `/kiln/`, as on GitHub Pages, so that a link that works only at the
//! root of a host is noticed.

import { spawnSync } from "node:child_process";
import { readFileSync, statSync, watch } from "node:fs";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";
import { OUTPUT_DIRECTORY, REPOSITORY_DIRECTORY, SITE_DIRECTORY } from "./repository.ts";

const PORT = Number(process.env["PORT"] ?? 4180);
const BASE = "/kiln/";

/** The time without another change after which a build starts. */
const SETTLING_TIME_MS = 200;

const MEDIA_TYPES: Record<string, string> = {
  ".css": "text/css",
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".json": "application/json",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".txt": "text/plain; charset=utf-8",
  ".wasm": "application/wasm",
  ".woff2": "font/woff2",
};

/** Builds in a new process, which loads the changed modules. */
function build(): void {
  const script = join(import.meta.dirname, "build.ts");
  const environment = { ...process.env, KILN_SITE_URL: `http://localhost:${PORT}${BASE}` };
  spawnSync(process.execPath, [...process.execArgv, script], {
    stdio: "inherit",
    env: environment,
  });
}

const server = createServer((request, response) => {
  const { pathname } = new URL(request.url ?? "/", "http://localhost");
  if (!pathname.startsWith(BASE)) {
    response.writeHead(302, { location: BASE }).end();
    return;
  }
  const path = normalize(decodeURIComponent(pathname.slice(BASE.length)));
  const found = readPage(join(OUTPUT_DIRECTORY, path));
  const { file, content } = found ?? readPage(join(OUTPUT_DIRECTORY, "404.html")) ?? {};
  if (file === undefined) {
    response.writeHead(503, { "retry-after": "1" }).end("The site is being built.");
    return;
  }
  response.writeHead(found === undefined ? 404 : 200, {
    "content-type": MEDIA_TYPES[extname(file)] ?? "application/octet-stream",
    "cache-control": "no-store",
  });
  response.end(content);
});

/** Reads a file, or the page of a directory. A build can remove any of them at any time. */
function readPage(path: string): { file: string; content: Buffer } | undefined {
  if (!path.startsWith(OUTPUT_DIRECTORY)) return undefined;
  const isDirectory = statSync(path, { throwIfNoEntry: false })?.isDirectory();
  const file = isDirectory ? join(path, "index.html") : path;
  try {
    return { file, content: readFileSync(file) };
  } catch {
    return undefined;
  }
}

let timer: NodeJS.Timeout | undefined;
const sources = [
  join(REPOSITORY_DIRECTORY, "docs"),
  join(REPOSITORY_DIRECTORY, "README.md"),
  join(SITE_DIRECTORY, "source"),
];
for (const directory of sources) {
  watch(directory, { recursive: true }, () => {
    clearTimeout(timer);
    timer = setTimeout(build, SETTLING_TIME_MS);
  });
}

build();
server.listen(PORT, "127.0.0.1", () => console.log(`http://localhost:${PORT}${BASE}`));
