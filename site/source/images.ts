//! Draws the preview for links.
//!
//! This needs Chrome, so it is not a part of the build. The result is in `assets/`. The preview has no
//! numbers, so new benchmark results do not make it wrong.

import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { drawLogo, ORANGE } from "./brand/logo.ts";
import { drawForkBands } from "./figures/fork-bands.ts";
import { html, Markup } from "./html.ts";
import { SITE_DIRECTORY } from "./repository.ts";

const CHROME =
  process.env["CHROME"] ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

const ASSETS = join(SITE_DIRECTORY, "assets");
const FONT = join(
  SITE_DIRECTORY,
  "node_modules/@fontsource-variable/instrument-sans/files/instrument-sans-latin-wght-normal.woff2",
);

const MONO = join(
  SITE_DIRECTORY,
  "node_modules/@fontsource-variable/commit-mono/files/commit-mono-latin-wght-normal.woff2",
);

function draw(name: string, width: number, height: number, body: string, background = "ffffffff") {
  const directory = mkdtempSync(join(tmpdir(), "kiln-site-"));
  const page = join(directory, "page.html");
  writeFileSync(page, `<!doctype html><meta charset="utf-8">${body}`);
  execFileSync(
    CHROME,
    [
      "--headless",
      "--hide-scrollbars",
      "--allow-file-access-from-files",
      `--user-data-dir=${join(directory, "profile")}`,
      `--default-background-color=${background}`,
      `--window-size=${width},${height}`,
      `--screenshot=${join(ASSETS, name)}`,
      `file://${page}`,
    ],
    { stdio: "ignore" },
  );
  rmSync(directory, { recursive: true, force: true });
}

function previewBody(): string {
  return html`<style>
@font-face { font-family: Instrument; src: url("file://${new Markup(FONT)}"); font-weight: 400 700; }
@font-face { font-family: Commit; src: url("file://${new Markup(MONO)}"); font-weight: 400 700; }
body { margin: 0; width: 1200px; height: 630px; overflow: hidden; background: #fff; color: #15160f; font-family: Instrument; }
.logo { position: absolute; left: 60px; top: 34px; }
.logo svg { height: 56px; width: auto; }
p { margin: 0; }
.tagline { position: absolute; right: 60px; top: 41px; font-size: 25px; }
h1 { position: absolute; z-index: 1; left: 58px; top: 268px; margin: 0; font-size: 78px; font-weight: 600; line-height: .96; letter-spacing: -.04em; }
.fork-bands { position: absolute; inset: 140px 0 auto; display: grid; grid-template-columns: 470px 1fr 440px; align-items: center; }
.before, .after, .history > *, .narrow { display: none; }
.history { height: 320px; background: ${ORANGE}; }
.wide { width: 101%; height: 464px; fill: ${ORANGE}; }
ol { display: grid; gap: 16px; margin: 0; padding: 0; list-style: none; }
li { display: grid; grid-template-columns: 90px 1fr; align-items: center; height: 32px; background: ${ORANGE}; color: #0d0c08; font-size: 19px; }
code { font-family: Commit; font-size: 18px; }
</style>
<div class="logo">${drawLogo("currentColor")}</div><p class="tagline">Open-source virtual machine monitor for Linux and KVM</p>
<h1>Fork a<br>running VM</h1>${drawForkBands("vm", 10, { before: "", after: "", first: 0, last: 0 })}`
    .text;
}

draw("preview.png", 1200, 630, previewBody());
