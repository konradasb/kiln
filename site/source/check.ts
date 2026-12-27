//! Checks the built site: links, anchors, files, requests to other hosts and private names.
//!
//! This works on the output and not on the Markdown files, so it also finds the mistakes of the
//! generator.

import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, posix } from "node:path";
import { PRIVATE_NAMES } from "./documents/private-names.ts";
import { textOf } from "./html.ts";
import { OUTPUT_DIRECTORY } from "./repository.ts";

/** The path of the site on its host. */
const SITE_ROOT = new URL(process.env["KILN_SITE_URL"] ?? "http://localhost/").pathname;

/** An HTML file of the site. */
export interface BuiltPage {
  /** The path of the directory for a page with an `index.html`, otherwise that of the file. */
  path: string;
  html: string;
}

/** Returns the problems of the pages. `fileExists` receives paths relative to the root. */
export function findProblems(
  pages: readonly BuiltPage[],
  fileExists: (path: string) => boolean,
): string[] {
  const anchors = new Map(pages.map(({ path, html }) => [path, findIds(html)]));
  return pages.flatMap((page) =>
    [
      ...findDuplicates(anchors.get(page.path) ?? []).map((id) => `duplicate ID ${id}`),
      ...findBrokenAddresses(page, anchors, fileExists),
      ...findRequests(page.html).map((address) => `loads ${address} from another host`),
    ].map((problem) => `/${page.path}: ${problem}`),
  );
}

/** Finds pages that mention a private host. */
export function findPrivateNames(pages: readonly BuiltPage[]): string[] {
  return pages
    .filter(({ html }) => PRIVATE_NAMES.test(html))
    .map(({ path }) => `/${path}: mentions a private host`);
}

function findIds(html: string): string[] {
  return [...html.matchAll(/<[a-z][^>]*? id="([^"]+)"/g)].map(([, id = ""]) => textOf(id));
}

function findDuplicates(ids: readonly string[]): string[] {
  return [...new Set(ids.filter((id, index) => ids.indexOf(id) !== index))];
}

function findBrokenAddresses(
  { path, html }: BuiltPage,
  anchors: ReadonlyMap<string, readonly string[]>,
  fileExists: (path: string) => boolean,
): string[] {
  const addresses = [...html.matchAll(/<[a-z][^>]*? (?:href|src)="([^"]*)"/g)]
    .map(([, address = ""]) => textOf(address))
    .filter((address) => !/^(?:https?|mailto|data):/.test(address));
  return [...new Set(addresses)].flatMap((address) => {
    const [relative = "", fragment] = address.split("#");
    const target = relative === "" ? path : targetOf(path, relative);
    if (!anchors.has(target) && !fileExists(target)) return [`broken link ${address}`];
    if (fragment === undefined) return [];
    const exists = anchors.get(target)?.includes(decodeURIComponent(fragment)) ?? false;
    return exists ? [] : [`missing anchor ${address}`];
  });
}

/** Returns the path of an address. Only the page for missing addresses has absolute ones. */
function targetOf(path: string, address: string): string {
  if (!address.startsWith("/")) return posix.join("/", posix.dirname(`${path}x`), address).slice(1);
  const root = SITE_ROOT.replace(/\/*$/, "/");
  return address.startsWith(root) ? address.slice(root.length) : address;
}

/** Finds elements that load something from another host. Links that a reader follows are fine. */
function findRequests(html: string): string[] {
  const elements = html.match(/<(?:script|img|link|iframe|source|video|audio)\b[^>]*>/g) ?? [];
  const loaded = elements
    .filter((element) => !element.includes('rel="canonical"'))
    .flatMap((element) => /(?:src|href)="((?:https?:)?\/\/[^"]*)"/.exec(element)?.[1] ?? []);
  const imported = [...html.matchAll(/(?:@import|url\()\s*["']?((?:https?:)?\/\/[^"')]*)/g)];
  return [...loaded, ...imported.map(([, address = ""]) => address)];
}

function readPages(): BuiltPage[] {
  return readdirSync(OUTPUT_DIRECTORY, { recursive: true, encoding: "utf8" })
    .filter((file) => file.endsWith(".html"))
    .map((file) => ({
      path: file.replace(/(^|\/)index\.html$/, "$1"),
      html: readFileSync(join(OUTPUT_DIRECTORY, file), "utf8"),
    }));
}

if (process.argv[1] === import.meta.filename) {
  const pages = readPages();
  const isFile = (path: string) => {
    const file = join(OUTPUT_DIRECTORY, path);
    return existsSync(file) && statSync(file).isFile();
  };
  const problems = [...findProblems(pages, isFile), ...findPrivateNames(pages)];
  for (const problem of problems) console.error(problem);
  console.log(`Checked ${pages.length} pages: ${problems.length} problems`);
  process.exitCode = problems.length === 0 ? 0 : 1;
}
