//! Where users and developers of Kiln meet.

import { drawSlackMark } from "../../brand/slack-mark.ts";
import { html, type Markup } from "../../html.ts";
import { REPOSITORY_URL, SLACK_URL } from "../../repository.ts";

/** Renders the section. */
export function renderCommunity(): Markup {
  return html`<section class="community" aria-labelledby="community">
<div class="heading">
<h2 id="community">Guests are isolated. Users are not.</h2>
<div>
<p class="lead">Get help with a setup, show what you run on Kiln, and discuss the design with its developers.</p>
<p class="actions"><a class="action slack" href="${SLACK_URL}">${drawSlackMark()}Join the Slack</a></p>
</div>
</div>
<dl>
<div><dt><a href="${SLACK_URL}">Slack</a></dt><dd>Quick questions, and news about releases</dd></div>
<div><dt><a href="${REPOSITORY_URL}/discussions">Discussions</a></dt><dd>Ideas and longer questions, with answers that a search finds later</dd></div>
<div><dt><a href="${REPOSITORY_URL}/issues">Issues</a></dt><dd>Bugs and feature requests</dd></div>
<div><dt><a href="${REPOSITORY_URL}/labels/good%20first%20issue">First contributions</a></dt><dd>Small tasks for a first pull request, with the files to change</dd></div>
</dl>
</section>`;
}
