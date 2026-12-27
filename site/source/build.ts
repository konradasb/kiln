//! Builds the site into `dist`.

import { readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { createIndex } from "pagefind";
import { copy, write, writeAssets } from "./assets.ts";
import {
  API_REFERENCE_PATH,
  DECISIONS,
  DECISIONS_PATH,
  type DocumentPage,
  isMarkdown,
  PAGES,
  RAW_FILES,
  RELEASE_NOTES,
  RELEASES_PATH,
  SPEC_FIELDS_PATH,
} from "./documents/catalogue.ts";
import { type RenderedDocument, renderDocument } from "./markdown/render.ts";
import { renderDocumentPage } from "./pages/document-page.ts";
import { type Page, renderPage } from "./pages/layout.ts";
import { renderMainPage } from "./pages/main-page.ts";
import { renderNotFound } from "./pages/not-found.ts";
import {
  type RenderedRecord,
  renderDecisionList,
  renderReleaseList,
} from "./pages/record-lists.ts";
import { renderApiReference } from "./reference/api-reference.ts";
import { renderSpecFields } from "./reference/spec-fields.ts";
import { OUTPUT_DIRECTORY, REPOSITORY_DIRECTORY, readRepositoryFile } from "./repository.ts";

/** Builds everything except for the search index. */
export function buildPages(): number {
  rmSync(OUTPUT_DIRECTORY, { recursive: true, force: true });
  const assets = writeAssets();
  for (const [source, path] of RAW_FILES) copy(join(REPOSITORY_DIRECTORY, source), path);

  const pages = [renderMainPage(), ...renderDocumentation()];
  for (const page of pages) write(`${page.path}index.html`, renderPage(page, assets));
  write("404.html", renderNotFoundPage(assets));
  // GitHub Pages would otherwise process the files with Jekyll.
  write(".nojekyll", "");
  return pages.length;
}

/** Adds the search index, which consists of static files, too. */
export async function buildSearchIndex(): Promise<void> {
  const { index, errors } = await createIndex({ forceLanguage: "en" });
  if (index === undefined) throw new Error(errors.join("\n"));
  await index.addDirectory({ path: OUTPUT_DIRECTORY });
  await index.writeFiles({ outputPath: join(OUTPUT_DIRECTORY, "pagefind") });
  await index.deleteIndex();
  // The site has its own search dialog.
  const directory = join(OUTPUT_DIRECTORY, "pagefind");
  for (const file of readdirSync(directory)) {
    if (/(?:-ui|-highlight)\.(?:js|css)$/.test(file)) rmSync(join(directory, file));
  }
}

function renderDocumentation(): Page[] {
  const decisions = DECISIONS.map(renderRecord);
  const releases = RELEASE_NOTES.map(renderRecord);
  const generated: Record<string, () => RenderedDocument> = {
    [API_REFERENCE_PATH]: renderApiReference,
    [SPEC_FIELDS_PATH]: renderSpecFields,
    [DECISIONS_PATH]: () => renderDecisionList(decisions),
    [RELEASES_PATH]: () => renderReleaseList(releases),
  };
  const documents = PAGES.map((page) => {
    if (isMarkdown(page)) return renderRecord(page);
    const render = generated[page.path];
    if (render === undefined) throw new Error(`Nothing renders the page ${page.path}`);
    return { page, document: render() };
  });
  const titles = new Map(
    [...decisions, ...releases].map(({ page, document }) => [page, document.title]),
  );
  return [...documents, ...decisions, ...releases].map(({ page, document }) =>
    renderDocumentPage(page, document, titles),
  );
}

function renderRecord(page: DocumentPage): RenderedRecord {
  return { page, document: renderDocument(readRepositoryFile(page.source), page) };
}

function renderNotFoundPage(assets: Parameters<typeof renderPage>[1]): string {
  const root = new URL(process.env["KILN_SITE_URL"] ?? "http://localhost/").pathname;
  return renderPage(
    renderNotFound((target) => root.replace(/\/*$/, "/") + target),
    assets,
  );
}

if (import.meta.main ?? process.argv[1] === import.meta.filename) {
  const start = performance.now();
  const pages = buildPages();
  await buildSearchIndex();
  const seconds = ((performance.now() - start) / 1000).toFixed(1);
  console.log(`Built ${pages} pages in ${seconds} s: ${OUTPUT_DIRECTORY}`);
  process.exit();
}
