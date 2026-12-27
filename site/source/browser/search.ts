//! The search dialog. The index is a part of the site, and the browser loads only the parts of it
//! that a query needs (https://pagefind.app).

/** The functions of Pagefind that this script uses. */
interface Pagefind {
  options(options: { baseUrl: string; excerptLength: number }): Promise<void>;
  init(): Promise<void>;
  debouncedSearch(query: string): Promise<{ results: PagefindResult[] } | null>;
}

interface PagefindResult {
  score: number;
  data(): Promise<PagefindPage>;
}

interface PagefindPage {
  url: string;
  meta: { title: string };
  excerpt: string;
  sub_results: { title: string; url: string; excerpt: string }[];
}

/** The number of pages in the list, and of sections for each of them. */
const MOST_PAGES = 12;
const MOST_SECTIONS = 3;

/** The number of results that compete for a place in the list. */
const CANDIDATES = 30;

/** The number of letters at the start of a word that a result has to contain. */
const LEAST_MATCH = 3;

/** Decision records, generated references, results and comparisons come after the guides. */
const SECONDARY_PAGES =
  /\/docs\/(?:(?:sdk|decisions|releases|benchmarks)\/.|features|developer-experience)/;
const SECONDARY_WEIGHT = 0.3;

const siteRoot = new URL(document.documentElement.dataset["root"] ?? "./", document.baseURI);
const dialog = document.querySelector<HTMLDialogElement>(".search");
const input = dialog?.querySelector("input");
const list = dialog?.querySelector("ul");
const status = dialog?.querySelector("[role=status]");
let index: Promise<Pagefind> | undefined;

async function loadIndex(): Promise<Pagefind> {
  const pagefind: Pagefind = await import(new URL("pagefind/pagefind.js", siteRoot).href);
  await pagefind.options({ baseUrl: siteRoot.pathname, excerptLength: 18 });
  await pagefind.init();
  return pagefind;
}

function open(): void {
  index ??= loadIndex();
  dialog?.showModal();
  input?.select();
}

function createLink(className: string, url: string, title: string, excerpt: string): HTMLLIElement {
  const item = document.createElement("li");
  item.className = className;
  const link = document.createElement("a");
  link.href = url;
  const name = document.createElement("strong");
  name.textContent = title;
  const text = document.createElement("span");
  // Pagefind escapes the text, and marks the words of the query with <mark>.
  text.innerHTML = excerpt;
  removeTitle(text, title);
  // An excerpt has a fixed number of words, and ends in the middle of a sentence.
  if (/[^\s.!?]\s*$/.test(text.textContent)) text.append("\u00a0…");
  link.append(name, text);
  item.append(link);
  return item;
}

/** Removes a title from the start of an excerpt, because the result shows it above. */
function removeTitle(excerpt: HTMLElement, title: string): void {
  if (!excerpt.textContent.startsWith(title)) return;
  let rest = title.length;
  while (rest > 0 && excerpt.firstChild !== null) {
    const { firstChild } = excerpt;
    const length = firstChild.textContent?.length ?? 0;
    if (length > rest) firstChild.textContent = firstChild.textContent?.slice(rest) ?? "";
    else firstChild.remove();
    rest -= length;
  }
  const next = excerpt.firstChild;
  if (next !== null) next.textContent = next.textContent?.replace(/^[.:]?\s*/, "") ?? "";
}

/**
 * Returns whether a page contains the start of a word of the query. Without an exact match, Pagefind
 * shortens a word until something matches, if need be to a single letter.
 */
function isMatch({ excerpt }: PagefindPage, query: string): boolean {
  const marked = [...excerpt.matchAll(/<mark>(.*?)<\/mark>/g)].map(([, word = ""]) =>
    word.toLowerCase(),
  );
  const starts = query
    .toLowerCase()
    .split(/\s+/)
    .map((word) => word.slice(0, LEAST_MATCH));
  return marked.length === 0 || marked.some((word) => starts.some((start) => word.includes(start)));
}

/** Loads the best results, and returns them in the order of the list. */
async function rank(results: readonly PagefindResult[], query: string): Promise<PagefindPage[]> {
  const candidates = await Promise.all(
    results.slice(0, CANDIDATES).map(async (result) => {
      const page = await result.data();
      const weight = SECONDARY_PAGES.test(page.url) ? SECONDARY_WEIGHT : 1;
      return { page, score: result.score * weight };
    }),
  );
  return candidates
    .filter(({ page }) => isMatch(page, query))
    .sort((one, other) => other.score - one.score)
    .slice(0, MOST_PAGES)
    .map(({ page }) => page);
}

async function search(query: string): Promise<void> {
  if (list == null || status == null) return;
  if (query.trim() === "") {
    list.replaceChildren();
    status.textContent = "";
    return;
  }
  index ??= loadIndex();
  const pagefind = await index;
  const found = await pagefind.debouncedSearch(query);
  // The result is null if the reader has typed more in the meantime.
  if (found === null) return;
  const pages = await rank(found.results, query);
  if (input?.value !== query) return;
  const exact = findSection(pages, query);
  list.replaceChildren(
    ...(exact ? [createLink("page", exact.url, exact.title, exact.excerpt)] : []),
    ...pages.flatMap((page) => {
      const sections = page.sub_results.filter(
        ({ url, title }) => url.includes("#") && url !== exact?.url && title !== page.meta.title,
      );
      return [
        createLink("page", page.url, page.meta.title, page.excerpt),
        ...sections
          .slice(0, MOST_SECTIONS)
          .map(({ url, title, excerpt }) => createLink("section", url, title, excerpt)),
      ];
    }),
  );
  list.scrollTop = 0;
  const count = pages.length === 0 ? 0 : found.results.length;
  status.textContent = count === 0 ? "No results" : `${count} ${count === 1 ? "page" : "pages"}`;
}

/** Finds the section whose heading is the query, such as an error code. It is the first result. */
function findSection(
  pages: readonly PagefindPage[],
  query: string,
): PagefindPage["sub_results"][number] | undefined {
  const wanted = query.trim().toLowerCase();
  for (const page of pages) {
    const section = page.sub_results.find(({ title }) => title.toLowerCase() === wanted);
    if (section?.url.includes("#")) return section;
  }
  return undefined;
}

/** Moves the focus between the input and the results. */
function moveFocus(step: number): void {
  const targets = [input, ...(list?.querySelectorAll("a") ?? [])];
  const current = targets.indexOf(document.activeElement as HTMLInputElement);
  targets[Math.min(targets.length - 1, Math.max(0, current + step))]?.focus();
}

for (const button of document.querySelectorAll<HTMLButtonElement>(".open-search")) {
  button.hidden = false;
  button.addEventListener("click", open);
}
input?.addEventListener("input", () => {
  search(input.value).catch((error: unknown) => {
    if (status) status.textContent = "The search index could not be loaded.";
    console.error(error);
  });
});
dialog?.querySelector("form")?.addEventListener("submit", (event) => {
  event.preventDefault();
  list?.querySelector("a")?.click();
});
dialog?.addEventListener("keydown", (event) => {
  // Browsers only empty the field at the first Escape.
  if (event.key === "Escape") {
    event.preventDefault();
    dialog.close();
  }
  if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
  event.preventDefault();
  moveFocus(event.key === "ArrowDown" ? 1 : -1);
});
dialog?.addEventListener("click", (event) => {
  // A click on the backdrop has the dialog itself as its target. A link can lead to this page.
  const target = event.target as Element;
  if (target === dialog || target.closest("a")) dialog.close();
});
document.addEventListener("keydown", (event) => {
  const isTyping = (event.target as Element).matches(
    "input:not([type=checkbox], [type=radio]), textarea",
  );
  const isShortcut =
    (event.key === "/" && !isTyping && !event.metaKey && !event.ctrlKey) ||
    (event.key === "k" && (event.metaKey || event.ctrlKey));
  if (!isShortcut || dialog?.open) return;
  event.preventDefault();
  open();
});
