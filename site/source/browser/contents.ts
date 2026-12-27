//! The table of contents: the mark at the current section, and a filter for long pages.

const contents = document.querySelector<HTMLElement>(".contents");
const links = [...(contents?.querySelectorAll<HTMLAnchorElement>("a") ?? [])];
const headings = links
  .map((link) => document.getElementById(decodeURIComponent(link.hash.slice(1))))
  .filter((heading) => heading !== null);

/** The distance from the top of the window at which a section becomes the current one. */
const READING_LINE = 120;

let scheduled = false;

function markCurrentSection(): void {
  scheduled = false;
  const passed = headings.findLastIndex(
    (heading) => heading.getBoundingClientRect().top < READING_LINE,
  );
  links.forEach((link, index) => {
    if (index === passed) link.setAttribute("aria-current", "location");
    else link.removeAttribute("aria-current");
  });
  const current = links[passed];
  if (contents === null || current === undefined) return;
  const { top, bottom } = current.getBoundingClientRect();
  const frame = contents.getBoundingClientRect();
  if (top < frame.top || bottom > frame.bottom) {
    contents.scrollTop += top - frame.top - frame.height / 3;
  }
}

if (headings.length > 0) {
  const schedule = () => {
    if (!scheduled) requestAnimationFrame(markCurrentSection);
    scheduled = true;
  };
  addEventListener("scroll", schedule, { passive: true });
  schedule();
}

/** Returns whether a text contains all words of a query, in any order. */
function matches(text: string | null, query: string): boolean {
  const content = text?.toLowerCase() ?? "";
  return query
    .toLowerCase()
    .split(/\s+/)
    .every((word) => content.includes(word));
}

const filter = contents?.querySelector<HTMLInputElement>("input");
filter?.addEventListener("input", () => {
  let parent: HTMLElement | undefined;
  for (const link of links) {
    const entry = link.closest("li");
    if (entry === null) continue;
    const isMatch = matches(link.textContent, filter.value);
    entry.hidden = !isMatch;
    // A heading stays as long as an entry below it matches.
    if (entry.className === "top") parent = entry;
    else if (isMatch && parent) parent.hidden = false;
  }
});
const filterLabel = filter?.closest("label");
if (filterLabel) filterLabel.hidden = false;

// The page of decision records has the same filter for its list.
const recordFilter = document.querySelector<HTMLInputElement>(".record-filter input");
recordFilter?.addEventListener("input", () => {
  for (const record of document.querySelectorAll<HTMLElement>(".records li")) {
    record.hidden = !matches(record.textContent, recordFilter.value);
  }
});
const recordLabel = recordFilter?.closest("label");
if (recordLabel) recordLabel.hidden = false;

// The navigation has a button only in a narrow window, so it has to be open in a wide one.
const navigation = document.querySelector<HTMLDetailsElement>(".navigation details");
window.matchMedia("(width < 900px)").addEventListener("change", ({ matches }) => {
  if (navigation !== null) navigation.open = !matches;
});

const currentPage = navigation?.querySelector<HTMLElement>("[aria-current]");
const frame = navigation?.parentElement;
if (currentPage && frame && currentPage.offsetTop > frame.clientHeight - 80) {
  frame.scrollTop = currentPage.offsetTop - frame.clientHeight / 2;
}
