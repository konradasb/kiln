//! Checks in a browser that the 1,000 VMs with all of their numbers are visible at once on a laptop.
//! The check needs an installed Chrome or Chromium, and is left out without one.

import { execFile } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";
import { promisify } from "node:util";
import { OUTPUT_DIRECTORY } from "./repository.ts";

/** The windows of laptops, without the bars of the browser. */
const WINDOWS = ["1440x780", "1440x700", "1280x720", "1512x860"];

/** The smallest distance of the section from the header and from the lower edge of the window. */
const MARGIN = 12;

const BROWSERS = [
  process.env["CHROME"],
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
];

const TYPES: Record<string, string> = {
  ".html": "text/html",
  ".css": "text/css",
  ".js": "text/javascript",
  ".svg": "image/svg+xml",
};

/** A page with the main page in a frame of each size, with its scripts and without them. It writes the
 * free space into its title. */
const MEASUREMENT = `<!doctype html><title></title>
${["", ' sandbox="allow-same-origin"'].flatMap((scripts) => WINDOWS.map((size) => `<iframe src="/"${scripts} width="${size.split("x")[0]}" height="${size.split("x")[1]}"></iframe>`)).join("")}
<script>addEventListener("load", () => {
  document.title = [...document.querySelectorAll("iframe")].map((frame) => {
    const page = frame.contentDocument;
    const box = (selector) => page.querySelector(selector).getBoundingClientRect();
    const section = box(".thousand .conditions").bottom - box("#thousand").top;
    return Math.floor(frame.clientHeight - box(".site-header").height - section);
  }).join(" ");
});</script>`;

const browser = BROWSERS.find((path) => path !== undefined && existsSync(path));
if (browser === undefined) {
  console.log("The layout has not been checked, because there is no Chrome");
} else {
  const free = await measure(browser);
  const tooHigh = [...WINDOWS, ...WINDOWS.map((size) => `${size} without scripts`)].filter(
    (_, index) => !((free[index] ?? Number.NaN) >= 2 * MARGIN),
  );
  console.log(`Free space beside the 1,000 VMs, in pixels: ${free.join(", ")}`);
  if (tooHigh.length > 0) {
    console.error(`The section with the 1,000 VMs is too high for ${tooHigh.join(", ")}`);
    process.exitCode = 1;
  }
}

/** Returns the height that the section leaves free in each window. */
async function measure(program: string): Promise<number[]> {
  const server = createServer(({ url = "/" }, response) => {
    const path = normalize(new URL(url, "http://localhost").pathname);
    const file = join(OUTPUT_DIRECTORY, path === "/" ? "index.html" : path);
    response.setHeader("content-type", TYPES[extname(file)] ?? "application/octet-stream");
    if (path === "/measurement.html") response.end(MEASUREMENT);
    else if (existsSync(file)) response.end(readFileSync(file));
    else response.writeHead(404).end();
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const profile = mkdtempSync(join(tmpdir(), "kiln-layout-"));
  try {
    const { port } = server.address() as AddressInfo;
    const page = await promisify(execFile)(
      program,
      [
        "--headless",
        "--no-sandbox",
        "--disable-gpu",
        `--user-data-dir=${profile}`,
        "--virtual-time-budget=5000",
        "--dump-dom",
        `http://127.0.0.1:${port}/measurement.html`,
      ],
      { timeout: 60_000 },
    ).then(({ stdout }) => stdout, completePage);
    return (/<title>([^<]*)/.exec(page)?.[1] ?? "").split(" ").map(Number);
  } finally {
    server.close();
    rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
  }
}

/** Returns the page if the browser has printed all of it before it failed. On a busy machine, Chrome
 * can end itself during its shutdown. */
function completePage(failure: Error & { stdout?: string }): string {
  if (failure.stdout?.trimEnd().endsWith("</html>")) return failure.stdout;
  throw failure;
}
