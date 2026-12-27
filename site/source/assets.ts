//! Style sheets, scripts, fonts and images of the built site.

import { createHash } from "node:crypto";
import { cpSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { dirname, join } from "node:path";
import type { AssetPaths } from "./pages/layout.ts";
import { OUTPUT_DIRECTORY, SITE_DIRECTORY } from "./repository.ts";

/** The style sheets, in the order of the cascade. */
const STYLES = [
  "fonts",
  "tokens",
  "base",
  "header",
  "search",
  "code",
  "document",
  "diagrams",
  "main",
  "vm-host",
  "layer-stack",
  "durations",
  "copy-passes",
  "clone-sheets",
  "vm-wall",
  "closing",
  "comparison",
  "blog",
  "fork-bands",
];

/** The fonts, by their names in the site. All have the SIL Open Font License. */
const FONTS: Record<string, string> = {
  "instrument-sans.woff2": "instrument-sans/files/instrument-sans-latin-wght-normal.woff2",
  "instrument-sans-italic.woff2": "instrument-sans/files/instrument-sans-latin-wght-italic.woff2",
  "commit-mono.woff2": "commit-mono/files/commit-mono-latin-wght-normal.woff2",
};

/** Writes all assets, and returns the directory whose name depends on the styles and scripts. */
export function writeAssets(): AssetPaths {
  const files = new Map([["site.css", readStyles()], ...readScripts()]);
  const hash = createHash("sha256");
  for (const content of files.values()) hash.update(content);
  const directory = `assets/${hash.digest("hex").slice(0, 10)}/`;
  for (const [name, content] of files) write(directory + name, content);

  for (const [name, source] of Object.entries(FONTS)) {
    copy(join(SITE_DIRECTORY, "node_modules/@fontsource-variable", source), `assets/fonts/${name}`);
  }
  for (const family of ["instrument-sans", "commit-mono"]) {
    const licence = join(SITE_DIRECTORY, "node_modules/@fontsource-variable", family, "LICENSE");
    copy(licence, `assets/fonts/${family}-licence.txt`);
  }
  copy(join(SITE_DIRECTORY, "assets"), "assets");
  return { directory };
}

/** Writes a text file of the site. */
export function write(path: string, content: string): void {
  const target = join(OUTPUT_DIRECTORY, path);
  mkdirSync(dirname(target), { recursive: true });
  writeFileSync(target, content);
}

/** Copies a file or a directory into the site. */
export function copy(source: string, path: string): void {
  cpSync(source, join(OUTPUT_DIRECTORY, path), { recursive: true });
}

function readStyles(): string {
  const read = (name: string) =>
    readFileSync(join(import.meta.dirname, "styles", `${name}.css`), "utf8");
  // Without comments and indentation, the sheet is about a third smaller.
  return STYLES.map(read)
    .join("")
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/\n\s*/g, "\n");
}

/** Reads the scripts. Node.js removes the types, so there is no bundler. */
function readScripts(): [string, string][] {
  const directory = join(import.meta.dirname, "browser");
  return readdirSync(directory).map((name) => {
    const source = stripTypeScriptTypes(readFileSync(join(directory, name), "utf8"));
    const script = source.replace(/(from "\.\/[^"]+)\.ts"/g, '$1.js"').replace(/^\s*\n/gm, "");
    return [name.replace(".ts", ".js"), script];
  });
}
