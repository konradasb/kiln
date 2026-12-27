//! The reference of all fields of the VM spec.

import { html, Markup } from "../html.ts";
import type { Heading } from "../markdown/headings.ts";
import { type RenderedDocument, renderHeading } from "../markdown/render.ts";
import { prose, renderFields, SPEC_TABLES, TOP_LEVEL_FIELDS } from "./spec-tables.ts";

/** Renders the reference as the content of a page. */
export function renderSpecFields(): RenderedDocument {
  const contents: Heading[] = [];
  const tables = SPEC_TABLES.map(({ key, header, description, fields }) => {
    const heading = { depth: 2, anchor: key, text: header };
    contents.push(heading);
    contents.push(
      ...fields
        .filter(({ isTable }) => !isTable)
        .map(({ name }) => ({ depth: 3, anchor: `${key}.${name}`, text: name })),
    );
    return html`<section>
${new Markup(renderHeading(heading, html`<code>${header}</code>`.text))}
${prose(description)}
${renderFields(fields, `${key}.`)}
</section>`;
  });
  return {
    title: "Spec fields",
    description:
      "Every field of the VM spec, with its type, default and range, from the JSON Schema.",
    contents,
    html: html`<p>Every field of the <a href="../spec/">VM spec</a>, from the <a href="../vm.schema.json">JSON Schema</a> that <code>kiln config schema</code> prints. The names are the same in a TOML file, in the API, in <code>--set</code> and in the output of <code>kiln inspect</code>. Only <code>boot.kernel</code> is required for a VM. “Required” below means that an entry needs the field.</p>
${renderFields(TOP_LEVEL_FIELDS, "")}
${tables}`.text,
  };
}
