//! Draws the preview for links.
//!
//! This needs Chrome, so it is not a part of the build. The result is in `assets/`. The preview has no
//! numbers, so new benchmark results do not make it wrong.

import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { drawLogo, ORANGE } from "./brand/logo.ts";
import { Picture, seeded } from "./browser/guest-picture.ts";
import { HOST_VMS, type HostVm, WALL_COLUMNS } from "./browser/host-vms.ts";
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

/** The size of the preview in pixels. */
const [WIDTH, HEIGHT] = [1200, 630];

/** The distance between two screens of the wall, the size of a dot, and the size of a unit. */
const [GAP, CELL] = [4, 4];
const UNIT = (WIDTH + GAP) / WALL_COLUMNS;

/** The moment of the programs that the preview shows, in seconds. */
const MOMENT = 2.8;

/** Draws the screen of a VM at this moment. */
function drawScreen({ name, program, place }: HostVm, index: number): Markup {
  const [column, row, across, down] = place;
  const [left, top] = [(column - 1) * UNIT, (row - 1) * UNIT];
  const [width, height] = [across * UNIT - GAP, down * UNIT - GAP];
  const picture = new Picture(Math.floor(width / CELL), Math.floor(height / CELL));
  const draw = program(picture, seeded(index + 1));
  for (let time = 0; time < MOMENT; time += 1 / 30) draw(time);
  const dots = [...picture.levels].map((level, dot) => {
    const side = Math.sqrt(level) * CELL * 0.94;
    const x = left + (dot % picture.columns) * CELL + (CELL - side) / 2;
    const y = top + Math.floor(dot / picture.columns) * CELL + (CELL - side) / 2;
    return side < 0.8
      ? ""
      : `M${x.toFixed(2)} ${y.toFixed(2)}h${side.toFixed(2)}v${side.toFixed(2)}h-${side.toFixed(2)}z`;
  });
  const baseline = top + height - 7;
  return html`<rect x="${left}" y="${top}" width="${width}" height="${height}" fill="${ORANGE}"/><path d="${dots.join("")}" fill="#0d0c08"/><rect x="${left}" y="${baseline - 14}" width="${name.length * 8 + 13}" height="21" fill="${ORANGE}"/><text class="label" x="${left + 6}" y="${baseline}">${name}</text>`;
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
h1 { position: absolute; left: 57px; top: 108px; margin: 0; font-size: 91px; font-weight: 600; line-height: 1; letter-spacing: -.04em; white-space: nowrap; }
.wall { position: absolute; left: 0; top: 238px; }
.label { font: 700 13px Commit; }
</style>
<div class="logo">${drawLogo("currentColor")}</div><p class="tagline">Open-source virtual machine monitor for Linux and KVM</p>
<h1>MicroVMs in milliseconds</h1>
<svg class="wall" width="${WIDTH}" height="${WALL_COLUMNS * UNIT}">${HOST_VMS.map(drawScreen)}</svg>`
    .text;
}

draw("preview.png", WIDTH, HEIGHT, previewBody());
