//! The frame of every page: metadata, header, search dialog and footer.

import { relativeAddress } from "../addresses.ts";
import { drawGithubMark } from "../brand/github-mark.ts";
import { drawLogo } from "../brand/logo.ts";
import {
  BLOG_PATH,
  DECISIONS_PATH,
  DOCUMENTATION_PATH,
  FEED_PATH,
} from "../documents/catalogue.ts";
import { html, Markup } from "../html.ts";
import { keepTogether } from "../line-breaks.ts";
import { REPOSITORY_URL } from "../repository.ts";

/** The names of the generated files that every page uses. They contain a hash of the content. */
export interface AssetPaths {
  /** The directory with the style sheet and the scripts. */
  directory: string;
}

/** A page of the site. */
export interface Page {
  /** The address, relative to the root of the site, with a trailing slash. */
  path: string;
  title: string;
  description: string;
  /** The kind of page, as a class for the style sheet. */
  kind: "main" | "document" | "blog" | "message";
  /** The scripts of `browser/` in addition to those of every page. */
  scripts?: readonly string[];
  content: Markup;
  /** The footer, if it is not that of every page. */
  footer?: Markup;
}

/** The address of the published site, for previews and search engines, which need absolute links. */
export const SITE_URL = process.env["KILN_SITE_URL"]?.replace(/\/*$/, "/");

/** The scripts of every page. */
const COMMON_SCRIPTS = ["theme", "search", "code"];

/** Applies the stored theme before the first paint, so it has to be in the page itself. */
const THEME_SCRIPT =
  'try{let t=localStorage.getItem("theme");if(t)document.documentElement.dataset.theme=t}catch{}';

/** Returns the complete HTML of a page. */
export function renderPage(page: Page, assets: AssetPaths): string {
  // The page for missing addresses appears at any depth, so its links start at the root.
  const absoluteRoot = SITE_URL === undefined ? "/" : new URL(SITE_URL).pathname;
  const link = (target: string) =>
    page.kind === "message" ? absoluteRoot + target : relativeAddress(page.path, target);
  const heading = page.kind === "main" ? page.title : `${page.title} · Kiln`;
  const scripts = [...COMMON_SCRIPTS, ...(page.scripts ?? [])];
  const root = page.kind === "message" ? absoluteRoot : link("");
  return html`${new Markup("<!doctype html>")}
<html lang="en-GB" data-root="${root}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${heading}</title>
<meta name="description" content="${page.description}">
<meta property="og:title" content="${heading}">
<meta property="og:description" content="${page.description}">
<meta property="og:type" content="website">
<meta property="og:image" content="${SITE_URL ?? link("")}assets/preview.png">
<meta property="og:image:alt" content="MicroVMs in milliseconds: a wall of screens, each with the program of another VM">
<meta name="twitter:card" content="summary_large_image">
${SITE_URL !== undefined && page.kind !== "message" && html`<link rel="canonical" href="${SITE_URL}${page.path}">`}
${SITE_URL !== undefined && html`<link rel="alternate" type="application/atom+xml" title="Kiln" href="${link(FEED_PATH)}">`}
<meta name="theme-color" media="(prefers-color-scheme: light)" content="#ffffff">
<meta name="theme-color" media="(prefers-color-scheme: dark)" content="#111210">
<link rel="icon" href="${link("assets/icon.svg")}" type="image/svg+xml">
<link rel="icon" href="${link("assets/icon.png")}" type="image/png" sizes="64x64">
<link rel="apple-touch-icon" href="${link("assets/icon-180.png")}">
<script>${new Markup(THEME_SCRIPT)}</script>
<link rel="preload" href="${link("assets/fonts/instrument-sans.woff2")}" as="font" type="font/woff2" crossorigin>
<link rel="preload" href="${link("assets/fonts/commit-mono.woff2")}" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="${link(`${assets.directory}site.css`)}">
<noscript><style>label[hidden],button[hidden],.controls[hidden]{display:none}</style></noscript>
${scripts.map((name) => html`<script type="module" src="${link(`${assets.directory}${name}.js`)}"></script>`)}
</head>
<body class="${page.kind}">
<a class="skip" href="#content">Skip to the content</a>
${renderHeader(link)}
${new Markup(keepTogether(page.content.text))}
${page.footer ?? renderFooter(link)}
${renderSearch()}
</body>
</html>
`.text;
}

function renderHeader(link: (target: string) => string): Markup {
  return html`<header class="site-header">
<a class="logo" href="${link("")}" aria-label="Kiln">${drawLogo("currentColor")}</a>
<nav aria-label="Site"><a href="${link(DOCUMENTATION_PATH)}">Docs</a><a href="${link("docs/benchmarks/")}">Benchmarks</a><a href="${link(DECISIONS_PATH)}">Decisions</a><a href="${link(BLOG_PATH)}">Blog</a><a class="github" href="${REPOSITORY_URL}">${drawGithubMark()}GitHub</a></nav>
<div class="tools"><button type="button" class="open-search" aria-label="Search" hidden><svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><circle cx="6.5" cy="6.5" r="4.5"/><path d="m10 10 4.5 4.5"/></svg><span>Search</span><kbd aria-hidden="true">/</kbd></button><button type="button" class="theme" aria-label="Switch between light and dark mode" hidden><svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><circle cx="8" cy="8" r="6.5"/><path class="half" d="M8 1.5a6.5 6.5 0 0 1 0 13Z"/></svg></button></div>
</header>`;
}

function renderSearch(): Markup {
  return html`<dialog class="search" aria-label="Search">
<form><input type="search" aria-label="Search the documentation" placeholder="Search the documentation" autocomplete="off" spellcheck="false"><button type="button" onclick="this.closest('dialog').close()">Close</button></form>
<p role="status"></p>
<ul></ul>
</dialog>`;
}

function renderFooter(link: (target: string) => string): Markup {
  return html`<footer class="site-footer"><nav aria-label="Footer"><a class="github" href="${REPOSITORY_URL}">${drawGithubMark()}GitHub</a><a href="${link(DOCUMENTATION_PATH)}">Documentation</a><a href="${link(BLOG_PATH)}">Blog</a><a href="${REPOSITORY_URL}/releases">Releases</a><a href="${REPOSITORY_URL}/blob/main/SECURITY.md">Report a vulnerability</a></nav><p><a href="${REPOSITORY_URL}/blob/main/LICENSE">Apache License 2.0</a>. No cookies, and no requests to other hosts.</p></footer>`;
}
