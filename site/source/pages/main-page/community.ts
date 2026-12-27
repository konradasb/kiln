//! Where users and developers of Kiln meet.

import { html, type Markup } from "../../html.ts";
import { githubUrl, REPOSITORY_URL, SLACK_URL } from "../../repository.ts";

/** Renders the section. */
export function renderCommunity(): Markup {
  return html`<section class="community" aria-labelledby="community">
<div class="heading">
<h2 id="community">Guests are isolated. Users are not.</h2>
<div>
<p class="lead">Get help with a setup, show what you run on Kiln, and discuss the design with its developers.</p>
<p class="actions"><a class="action" href="${SLACK_URL}">Join the Slack</a></p>
</div>
</div>
<dl>
<div><dt><a href="${SLACK_URL}">Slack</a></dt><dd>Questions, ideas and news about releases</dd></div>
<div><dt><a href="${REPOSITORY_URL}/issues">Issues</a></dt><dd>Bugs and feature requests</dd></div>
<div><dt><a href="${githubUrl("CONTRIBUTING.md", "file")}">Contributing</a></dt><dd>The development environment, the tests and the rules for pull requests</dd></div>
<div><dt><a href="${githubUrl("SECURITY.md", "file")}">Vulnerabilities</a></dt><dd>Report them in private, and not on Slack or in an issue</dd></div>
</dl>
</section>`;
}
