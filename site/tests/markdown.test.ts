//! The parts of the Markdown renderer that GitHub's syntax does not define.

import assert from "node:assert/strict";
import { test } from "node:test";
import { type DocumentPage, PAGES } from "../source/documents/catalogue.ts";
import { textOf } from "../source/html.ts";
import { keepTogether } from "../source/line-breaks.ts";
import { highlightConsole } from "../source/markdown/console.ts";
import { renderDocument } from "../source/markdown/render.ts";
import { drawSequence, parseSequence } from "../source/markdown/sequence-diagram.ts";

const PAGE = PAGES.find(({ source }) => source === "docs/forks.md") as DocumentPage;

test("A type is one piece of code with links to its names", () => {
  const { html } = renderDocument("# T\n\n`Promise`\\<[`Vm`](#vm)\\>\n\n`a`, `b`\n", PAGE);
  assert.ok(html.includes('<p><code>Promise&lt;<a href="#vm">Vm</a>&gt;</code></p>'), html);
  assert.ok(html.includes("<p><code>a</code>, <code>b</code></p>"));
});

test("A session has prompts, commands with several lines, and output", () => {
  const rendered = highlightConsole("$ kiln run \\\n  --name web\nweb\n# HELP kiln_up State");
  assert.equal(rendered.match(/class="prompt"/g)?.length, 1);
  assert.match(textOf(rendered), /^\$ kiln run \\\n {2}--name web\nweb\n/);
  assert.ok(rendered.includes('<span class="output">web</span>'));
  assert.ok(rendered.includes('<span class="output"># HELP kiln_up State</span>'));
});

test("Headings have the anchors of GitHub", () => {
  const markdown = "# Title\n\nFirst *paragraph*.\n\n## `kiln fork` & more\n\n## Same\n\n## Same\n";
  const document = renderDocument(markdown, PAGE);
  assert.equal(document.title, "Title");
  assert.equal(document.description, "First paragraph.");
  assert.deepEqual(
    document.contents.map(({ anchor }) => anchor),
    ["kiln-fork--more", "same", "same-1"],
  );
});

test("An old anchor remains, unless a heading has the same one", () => {
  const markdown = '# Title\n\n<a name="Old"></a>\n\n<a name="new"></a>\n\n## New\n';
  const { html } = renderDocument(markdown, PAGE);
  assert.ok(html.includes('id="Old"'));
  assert.equal(html.match(/id="new"/g)?.length, 1);
});

test("Neighbouring examples become tabs", () => {
  const example = (name: string) =>
    `<details><summary>${name}</summary>\n\n\`\`\`text\n${name} code\n\`\`\`\n\n</details>\n\n`;
  const { html } = renderDocument(`# Title\n\n${example("Python")}${example("Go")}`, PAGE);
  assert.equal(html.match(/type="radio"/g)?.length, 2);
  assert.ok(!html.includes("<details"));
});

test("A sequence diagram has participants, messages, notes and blocks", () => {
  const source =
    "sequenceDiagram\nparticipant S as Source\nS->>D: pages\nloop twice\nD-->>S: done\nend\nNote over S,D: both";
  const sequence = parseSequence(source);
  assert.deepEqual(sequence.participants, ["Source", "D"]);
  assert.deepEqual(
    sequence.steps.map(({ kind }) => kind),
    ["message", "block", "message", "end", "note"],
  );
  assert.ok(drawSequence(sequence, "test").includes("Sequence between Source and D"));
  assert.throws(() => parseSequence("sequenceDiagram\nautonumber"), /Unknown statement/);
});

test("The type of a server stays on one line", () => {
  assert.equal(
    keepTogether("<p>On an m7i.metal-24xl.</p>"),
    '<p>On an <span class="unbroken">m7i.metal-24xl</span>.</p>',
  );
});

test("Short names in code stay on one line", () => {
  assert.equal(keepTogether("<code>x86-64</code>"), '<code class="unbroken">x86-64</code>');
  assert.equal(keepTogether("<code>vcpus</code>"), "<code>vcpus</code>");
  const long = "<code>sysctl net.ipv4.ping_group_range</code>";
  assert.equal(keepTogether(long), long);
  assert.equal(
    keepTogether("<code>--set lifecycle.hotplug=true</code>"),
    '<code><span class="unbroken">--set</span> lifecycle.hotplug=true</code>',
  );
  assert.equal(
    keepTogether("<code>PUT /v1/vms/{vm}/disks/{id}/merged-layer</code>"),
    '<code>PUT /v1/vms/{vm}/disks/{id}/<wbr><span class="unbroken">merged-layer</span></code>',
  );
  const path = keepTogether("<code>/sys/devices/system/cpu/cpu0/online</code>");
  assert.equal(path, "<code>/sys/<wbr>devices/<wbr>system/<wbr>cpu/<wbr>cpu0/<wbr>online</code>");
  assert.equal(keepTogether("<pre><code>a-b</code></pre>"), "<pre><code>a-b</code></pre>");
});

test("A number and its unit stay on one line, except in code", () => {
  assert.equal(keepTogether("<p>3.3 ms, 4 KiB</p>"), "<p>3.3\u00a0ms, 4\u00a0KiB</p>");
  assert.equal(keepTogether("<p>1 vCPU, 487 VMs/s</p>"), "<p>1\u00a0vCPU, 487\u00a0VMs/s</p>");
  assert.equal(keepTogether("<p>Kiln 1.0 is</p>"), "<p>Kiln\u00a01.0 is</p>");
  assert.equal(keepTogether("Kiln 1.0-dev."), '<span class="unbroken">Kiln 1.0-dev</span>.');
  assert.equal(keepTogether("<pre>sleep 3 s</pre>"), "<pre>sleep 3 s</pre>");
  assert.equal(keepTogether('<a title="4 MiB">3 sites</a>'), '<a title="4 MiB">3 sites</a>');
});
