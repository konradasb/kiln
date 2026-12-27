//! The blog: the list of its posts, each post, and the feed for readers.

import { relativeAddress } from "../addresses.ts";
import { FORK_ONE, FORK_TEN } from "../benchmarks/metric-names.ts";
import { type HostResults, RUNS } from "../benchmarks/results.ts";
import { duration } from "../benchmarks/rounding.ts";
import { BLOG_PATH, FEED_PATH, type Post } from "../documents/catalogue.ts";
import { drawForkBands } from "../figures/fork-bands.ts";
import { html, Markup } from "../html.ts";
import type { RenderedDocument } from "../markdown/render.ts";
import type { Page } from "./layout.ts";
import { GUEST } from "./main-page/guest.ts";

/** A post with its rendered text. */
export interface RenderedPost {
  post: Post;
  document: RenderedDocument;
}

/** The number of clones of the measurement. */
const CLONES = 10;

/** Renders the list of all posts, the newest first. */
export function renderBlog(posts: readonly RenderedPost[]): Page {
  return {
    path: BLOG_PATH,
    title: "Blog",
    description: "How Kiln works inside, with the measurements and the mistakes.",
    kind: "blog",
    content: html`<main id="content">
<h1>Blog</h1>
<p class="lead">How Kiln works inside, with the measurements and the mistakes.</p>
<ol class="posts">${posts.map(({ post, document }) => html`<li>${renderDate(post)}<div><h2><a href="${relativeAddress(BLOG_PATH, post.path)}">${document.title}</a></h2><p>${post.summary}</p></div></li>`)}</ol>
</main>`,
  };
}

/** Renders a post. Its drawing is between the title and the text, over the whole width. */
export function renderPost({ post, document }: RenderedPost, results: HostResults): Page {
  return {
    path: post.path,
    title: document.title,
    description: post.summary,
    kind: "blog",
    scripts: post.drawing === "fork" ? ["fork"] : [],
    content: html`<main id="content">
<article data-pagefind-body>
<header>
<p class="date"><a href="${relativeAddress(post.path, BLOG_PATH)}">Blog</a>, ${renderDate(post)}</p>
<h1 data-pagefind-meta="title">${document.title}</h1>
</header>
${post.drawing === "fork" && drawFork(results)}
<div class="text">
${new Markup(document.html)}
</div>
</article>
</main>`,
  };
}

/** Returns the Atom feed. A feed needs absolute addresses. */
export function renderFeed(posts: readonly RenderedPost[], siteUrl: string): string {
  const entries = posts.map(({ post, document }) => {
    const address = siteUrl + post.path;
    return html`<entry><title>${document.title}</title><link href="${address}"/><id>${address}</id><updated>${post.date}T00:00:00Z</updated><summary>${post.summary}</summary></entry>`;
  });
  const updated = posts.map(({ post }) => post.date).toSorted();
  return html`${new Markup('<?xml version="1.0" encoding="utf-8"?>')}
<feed xmlns="http://www.w3.org/2005/Atom"><title>Kiln</title><author><name>Kiln</name></author><link href="${siteUrl}${BLOG_PATH}"/><link rel="self" href="${siteUrl}${FEED_PATH}"/><id>${siteUrl}${BLOG_PATH}</id><updated>${updated.at(-1) ?? ""}T00:00:00Z</updated>${entries}</feed>
`.text;
}

function renderDate({ date }: Post): Markup {
  const text = new Date(date).toLocaleDateString("en-GB", {
    day: "numeric",
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  });
  return html`<time datetime="${date}">${text}</time>`;
}

function drawFork(results: HostResults): Markup {
  const [first, last] = [results.median(FORK_ONE), results.median(FORK_TEN)];
  return html`<figure class="fork">
${drawForkBands("agent", CLONES, { before: "One running VM", after: `Ten running VMs, ${duration(last)} later`, first, last })}
<div class="controls" hidden><button type="button" class="start">Fork in real time</button><button type="button" class="slow">60× slower</button></div>
<p class="hidden" role="status"></p>
<figcaption>The first clone runs after ${duration(first)}, and the animation spaces the others evenly. The commands in the guests are an example. Medians of ${RUNS} runs with a ${GUEST.mebibytes} MiB guest, AWS ${results.host.instance}.</figcaption>
</figure>`;
}
