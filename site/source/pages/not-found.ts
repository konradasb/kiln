//! The page for missing addresses.

import { DOCUMENTATION_PATH } from "../documents/catalogue.ts";
import { html } from "../html.ts";
import type { Page } from "./layout.ts";

/** Returns the page. Its links have the root of the site as a parameter. */
export function renderNotFound(link: (target: string) => string): Page {
  return {
    path: "404.html",
    title: "Page not found",
    description: "This address does not exist.",
    kind: "message",
    content: html`<main id="content">
<h1>Page not found</h1>
<p>No page has this address. It may have moved with a new version of the documentation.</p>
<p><a href="${link(DOCUMENTATION_PATH)}">Documentation</a> · <a href="${link("")}">Main page</a></p>
</main>`,
  };
}
