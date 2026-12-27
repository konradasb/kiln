//! Links in the Markdown files. Their targets are files of the repository, as on GitHub. This
//! module finds the page of the site for each target, or its address on GitHub.

import { posix } from "node:path";
import { relativeAddress } from "../addresses.ts";
import { anchorsBySection } from "../markdown/sections.ts";
import { githubUrl, kindOf, readRepositoryFile } from "../repository.ts";
import {
  BLOG_PATH,
  DECISIONS,
  DECISIONS_PATH,
  type DocumentPage,
  INDEX,
  PAGES,
  POSTS,
  RAW_FILES,
  RELEASE_NOTES,
  RELEASES_PATH,
  SPEC_FIELDS_PATH,
} from "./catalogue.ts";
import { isWithheld } from "./inclusion.ts";

/** Where a link leads. */
export type LinkTarget =
  | { kind: "internal"; address: string }
  | { kind: "external"; address: string }
  /** The target is not published. The text of the link remains. */
  | { kind: "none" };

/**
 * The page of each file. A file in several pages has the first of them. The README of the
 * repository is not here, because most of it is not a part of the documentation.
 */
const PAGES_BY_SOURCE: ReadonlyMap<string, DocumentPage> = new Map(
  [...PAGES, ...DECISIONS, ...RELEASE_NOTES, ...POSTS]
    .filter(({ source }) => source !== "README.md")
    .reverse()
    .map((page) => [page.source, page]),
);

/** The addresses of files and directories that are not the source of a page. */
const OTHER_ADDRESSES: ReadonlyMap<string, string> = new Map([
  ...RAW_FILES,
  ["docs/blog", BLOG_PATH],
  ["docs/decisions", DECISIONS_PATH],
  ["docs/releases", RELEASES_PATH],
]);

/** The addresses of the headings of files that are in several pages, by file and anchor. */
const PARTS: ReadonlyMap<string, string> = new Map(
  PAGES.flatMap(({ source, path, only = [] }) => {
    if (only.length === 0) return [];
    const sections = anchorsBySection(readRepositoryFile(source));
    return only
      .flatMap((name) => sections.get(name) ?? [])
      .map((anchor): [string, string] => [`${source}#${anchor}`, `${path}#${anchor}`]);
  }),
);

/** The JSON Schema of the spec. Its fragment is the name of a table, which GitHub ignores. */
const SCHEMA = "docs/vm.schema.json";

/**
 * Returns the label of the page for a link whose text is only the name of its file. On GitHub, a
 * reader sees files. On the site, only pages have names.
 */
export function labelOfFile(text: string, address: string, page: DocumentPage): string | undefined {
  if (!/^[\w./-]+\.md$/.test(text)) return undefined;
  const path = posix.join(posix.dirname(page.source), address.split("#")[0] ?? "");
  return PAGES_BY_SOURCE.get(path)?.label;
}

/** Finds the target of a link in a document. Throws an error if the file does not exist. */
export function resolveLink(address: string, page: DocumentPage): LinkTarget {
  if (/^[a-z]+:/i.test(address)) return { kind: "external", address };
  if (address.startsWith("#")) {
    // The heading can be on another page, if the file is in several ones.
    const target = PARTS.get(page.source + address) ?? page.path + address;
    return { kind: "internal", address: relativeAddress(page.path, target) };
  }

  const [relativePath = "", fragment] = address.split("#");
  const path = posix.join(posix.dirname(page.source), decodeURI(relativePath)).replace(/\/$/, "");
  if (isWithheld(path)) return { kind: "none" };

  const suffix = fragment === undefined ? "" : `#${fragment}`;
  const published = PARTS.get(path + suffix) ?? publishedAddress(path, suffix, page);
  if (published !== undefined) {
    return { kind: "internal", address: relativeAddress(page.path, published) };
  }
  const kind = kindOf(path);
  if (kind === undefined) throw new Error(`${page.source} links to ${path}, which does not exist`);
  return { kind: "external", address: githubUrl(path, kind) + suffix };
}

function publishedAddress(path: string, suffix: string, page: DocumentPage): string | undefined {
  if (path === SCHEMA && suffix !== "") return SPEC_FIELDS_PATH + suffix;
  const address =
    // The index lists the page of a JSON file, and other documents mean the file itself.
    (page !== INDEX ? OTHER_ADDRESSES.get(path) : undefined) ??
    PAGES_BY_SOURCE.get(path)?.path ??
    OTHER_ADDRESSES.get(path);
  return address === undefined ? undefined : address + suffix;
}
