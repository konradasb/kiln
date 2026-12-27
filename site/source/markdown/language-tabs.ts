//! Tabs for the same example in several languages.
//!
//! The Markdown files have a `<details>` element for each language, which works on GitHub. On the
//! site, neighbouring ones become a group of radio buttons with one panel each. The style sheet
//! shows the panel of the selected button, so the tabs work without a script.

import { escapeHtml } from "../html.ts";

const EXAMPLE =
  /<details(?: open)?><summary>(Python|Go|TypeScript|Rust)<\/summary>([\s\S]*?)<\/details>/g;
const GROUP = new RegExp(`(?:${EXAMPLE.source}\\s*){2,}`, "g");

/** Replaces the examples in the HTML of a document. */
export function addLanguageTabs(html: string): string {
  let groups = 0;
  return html.replace(GROUP, (group) => {
    groups += 1;
    const examples = [...group.matchAll(EXAMPLE)].map(([, language = "", code = ""]) => ({
      language,
      code,
    }));
    return languageTabs(`example-${groups}`, examples);
  });
}

/** Returns the tabs for one example. The name must be unique in the page. */
export function languageTabs(
  name: string,
  examples: readonly { language: string; code: string }[],
): string {
  const tabs = examples.map(({ language, code }, index) => {
    const id = `${name}-${language.toLowerCase()}`;
    const checked = index === 0 ? " checked" : "";
    return (
      `<input type="radio" name="${name}" id="${id}" value="${escapeHtml(language)}"${checked}>` +
      `<label for="${id}">${escapeHtml(language)}</label><div class="panel">${code}</div>`
    );
  });
  return `<fieldset class="languages"><legend class="hidden">Language</legend>${tabs.join("")}</fieldset>\n`;
}
