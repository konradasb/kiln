//! The reference of all API requests and their types, from the OpenAPI document.

import { marked } from "marked";
import { html, Markup } from "../html.ts";
import type { Heading } from "../markdown/headings.ts";
import { type RenderedDocument, renderHeading } from "../markdown/render.ts";
import { readRepositoryFile } from "../repository.ts";
import {
  type BodyContent,
  type OpenApi,
  type Operation,
  referencedName,
  type Schema,
  withoutNull,
} from "./openapi.ts";
import { limits, prose } from "./spec-tables.ts";

/** Renders the reference as the content of a page. */
export function renderApiReference(): RenderedDocument {
  const document = JSON.parse(readRepositoryFile("docs/openapi.json")) as OpenApi;
  const contents: Heading[] = [];
  const heading = (depth: number, anchor: string, text: string, content = html`${text}`) => {
    const entry = { depth, anchor, text };
    contents.push(entry);
    return new Markup(renderHeading(entry, content.text));
  };

  const operations = Object.entries(document.paths).flatMap(([path, methods]) =>
    Object.entries(methods).map(
      ([method, operation]) => html`<section class="operation-reference">
${heading(3, operation.operationId, operation.summary)}
<p class="request"><b class="${method}">${method.toUpperCase()}</b> <code>${breakable(path)}</code></p>
${renderOperation(operation)}
</section>`,
    ),
  );
  const schemas = Object.entries(document.components.schemas).map(
    ([name, schema]) => html`<section>
${heading(3, name, name, html`<code>${name}</code>`)}
${renderSchema(schema)}
</section>`,
  );
  // The headings of the parts come before their sections in the table of contents.
  const requests: Heading = { depth: 2, anchor: "requests", text: "Requests" };
  const types: Heading = { depth: 2, anchor: "types", text: "Types" };
  const firstType = contents.findIndex(({ text }) => text in document.components.schemas);
  contents.splice(firstType, 0, types);
  contents.unshift(requests);

  return {
    title: "API requests",
    description: "Every request of the Kiln API with its parameters, bodies and types.",
    contents,
    html: html`<p>Every request of the API, and every type of its bodies. The <a href="../api/">API guide</a> explains the rules that apply to all of them, and shows examples. The same content is available as <a href="../openapi.json">OpenAPI 3.1</a>, and the spec of a VM as <a href="../vm.schema.json">JSON Schema</a>.</p>
${new Markup(renderHeading(requests, "Requests"))}
${operations}
${new Markup(renderHeading(types, "Types"))}
${schemas}`.text,
  };
}

function renderOperation({ description, parameters, requestBody, responses }: Operation): Markup {
  const others = parameters?.filter(({ name }) => name !== "vm") ?? [];
  return html`${prose(description)}
${
  others.length > 0 &&
  html`<dl class="fields">${others.map(({ name, schema, description: meaning, in: location }) => html`<dt><code>${name}</code> <span>${typeName(schema)}, in the ${location}</span></dt><dd>${prose(meaning)}</dd>`)}</dl>`
}
<dl class="bodies">${requestBody && html`<dt>Request</dt><dd>${bodyTypes(requestBody.content)}</dd>`}
${Object.entries(responses).map(([status, response]) => html`<dt>${status === "default" ? "Error" : status}</dt><dd>${renderResponse(response)}</dd>`)}</dl>`;
}

/** Returns the type of a response, and its meaning. */
function renderResponse({ content, description }: Operation["responses"][string]): Markup {
  const types = bodyTypes(content);
  const meaning = inlineProse(description);
  return types.text === "" ? meaning : html`${types} <span>${meaning}</span>`;
}

/** Names the types of a body. The media type is given only if it is not JSON. */
function bodyTypes(content: BodyContent = {}): Markup {
  return html`${Object.entries(content).map(([mediaType, { schema }]) => {
    const type = schema?.contentSchema ?? schema;
    const isJson = mediaType.endsWith("json");
    return html`${type && (isJson || schema?.contentSchema) && typeName(type)}${!isJson && html` <code>${mediaType}</code>`}`;
  })}`;
}

function renderSchema(schema: Schema): Markup {
  const values = schema.oneOf?.filter((value) => value.const !== undefined) ?? [];
  const properties = Object.entries(schema.properties ?? {});
  return html`${prose(schema.description)}
${
  values.length > 0 &&
  html`<dl class="fields">${values.map((value) => html`<dt><code>"${value.const}"</code></dt><dd>${prose(value.description)}</dd>`)}</dl>`
}${
  properties.length > 0 &&
  html`<dl class="fields">${properties.map(([name, property]) => renderProperty(name, property, schema.required?.includes(name) ?? false))}</dl>`
}${values.length === 0 && properties.length === 0 && html`<p>${typeName(schema)}${limits(schema)}</p>`}`;
}

function renderProperty(name: string, property: Schema, isRequired: boolean): Markup {
  return html`<dt><code>${name}</code> <span>${typeName(property)}${isRequired && ", required"}${limits(property)}</span></dt><dd>${prose(property.description)}</dd>`;
}

function typeName(original: Schema): Markup {
  const schema = withoutNull(original);
  const name = referencedName(schema);
  if (name !== undefined) return html`<a href="#${name}">${name}</a>`;
  if (schema.type === "array") return html`list of ${typeName(schema.items ?? {})}`;
  if (typeof schema.additionalProperties === "object") {
    return html`map from string to ${typeName(schema.additionalProperties)}`;
  }
  const alternatives = schema.anyOf ?? schema.oneOf;
  if (alternatives !== undefined && schema.type === undefined) {
    return html`${alternatives.map((alternative, index) => html`${index > 0 && " or "}${typeName(alternative)}`)}`;
  }
  return html`${schema.const ?? [schema.type ?? "any value"].flat().join(" or ")}`;
}

function inlineProse(markdown: string): Markup {
  return new Markup(marked.parseInline(markdown, { async: false }));
}

/** Allows a line break after each slash of a path. */
function breakable(path: string): Markup {
  return html`${path.split(/(?=\/)/).map((part) => html`${part}<wbr>`)}`;
}
