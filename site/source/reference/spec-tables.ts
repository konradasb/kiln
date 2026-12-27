//! The tables of the VM spec and their fields, from the JSON Schema that Kiln generates.

import { marked } from "marked";
import { html, Markup } from "../html.ts";
import { readRepositoryFile } from "../repository.ts";
import { type Schema, withoutNull } from "./openapi.ts";

/** A table of the spec, such as `[cpu]` or `[[disks]]`. */
export interface SpecTable {
  /** The path in the spec, such as `disks.server`. It is also the anchor. */
  key: string;
  /** The table as TOML writes it. */
  header: string;
  description: string;
  fields: readonly SpecField[];
}

/** A field of a table. */
export interface SpecField {
  name: string;
  /** The type, the default and the range. */
  type: Markup;
  description: string;
  /** Whether the field is a table with a list of its own. */
  isTable: boolean;
  /** The possible values, if the field is an enumeration. */
  values: readonly Schema[];
}

/** The tables of the first level, in the order of the example in `docs/INTERFACE.md`. */
const ORDER: readonly string[] = [
  "boot",
  "cpu",
  "memory",
  "balloon",
  "io",
  "disks",
  "networks",
  "shares",
  "vhost_user",
  "pmem",
  "vsock",
  "serial",
  "rate_limits",
  "lifecycle",
  "metadata",
];

/** The schema of a rate limit, which several tables use. */
const RATE_LIMIT = "RateLimitSpec";

/** Names for texts with a pattern. */
const PATTERNS: readonly [RegExp, string][] = [
  [/KMGT/, "size, such as 1GiB"],
  [/\{5\}/, "MAC address"],
  [/0x/, "hexadecimal number"],
];

interface SpecSchema extends Schema {
  $defs: Record<string, Schema>;
  properties: Record<string, Schema>;
}

const SPEC = JSON.parse(readRepositoryFile("docs/vm.schema.json")) as SpecSchema;

/** The fields outside of all tables. */
export const TOP_LEVEL_FIELDS: readonly SpecField[] = fieldsOf(
  {
    properties: Object.fromEntries(
      Object.entries(SPEC.properties).filter(([name]) => !ORDER.includes(name)),
    ),
  },
  "",
);

/** All tables, each one before the tables in it. */
export const SPEC_TABLES: readonly SpecTable[] = ORDER.flatMap((name) => {
  const property = SPEC.properties[name];
  if (property === undefined) throw new Error(`The schema of the spec has no table ${name}`);
  return tablesOf(name, property);
});

/** Returns a list of fields. Each one has an anchor of the prefix and its name, such as `disks.path`. */
export function renderFields(fields: readonly SpecField[], anchorPrefix: string): Markup {
  if (fields.length === 0) return html``;
  return html`<dl class="fields">${fields.map(({ name, type, description, isTable, values }) => {
    const id = !isTable && html` id="${anchorPrefix}${name}"`;
    return html`<dt${id}><code>${name}</code> <span>${type}</span></dt><dd>${prose(description)}${
      values.length > 1 &&
      html`<ul>${values.map((value) => html`<li><code>"${value.const}"</code>: ${inlineProse(value.description)}</li>`)}</ul>`
    }</dd>`;
  })}</dl>`;
}

/** Returns Markdown as HTML. */
export function prose(markdown = ""): Markup {
  return new Markup(marked.parse(markdown, { async: false }));
}

function inlineProse(markdown = ""): Markup {
  return new Markup(marked.parseInline(markdown, { async: false }));
}

function tablesOf(key: string, property: Schema): SpecTable[] {
  const { schema, header } = tableOf(key, property);
  const nested = Object.entries(schema.properties ?? {}).filter(([, field]) => isTable(field));
  return [
    {
      key,
      header,
      description: property.description ?? schema.description ?? "",
      fields: fieldsOf(schema, `${key}.`),
    },
    ...nested.flatMap(([name, field]) => tablesOf(`${key}.${name}`, field)),
  ];
}

/** Returns the schema with the fields of a table, whether it is a table, a list or a map. */
function tableOf(key: string, property: Schema): { schema: Schema; header: string } {
  if (property.items !== undefined) {
    return { schema: resolve(property.items), header: `[[${key}]]` };
  }
  const entries = property.additionalProperties;
  if (typeof entries === "object") return { schema: resolve(entries), header: `[${key}.NAME]` };
  return { schema: resolve(property), header: `[${key}]` };
}

function fieldsOf({ properties = {}, required = [] }: Schema, prefix: string): SpecField[] {
  const fields = Object.entries(properties).map(([name, property]) => ({
    name,
    type: html`${typeName(property, prefix + name)}${required.includes(name) && ", required"}${limits(property)}`,
    description: property.description ?? "",
    isTable: isTable(property),
    values: resolve(property).oneOf ?? [],
  }));
  // The schema has the alphabetical order. A reader needs the required fields first.
  const rank = ({ name }: SpecField) => (required.includes(name) ? 0 : 1);
  return fields.sort((one, other) => rank(one) - rank(other));
}

function isTable(field: Schema): boolean {
  return resolve(field).properties !== undefined && !isRateLimit(field);
}

function isRateLimit(field: Schema): boolean {
  return withoutNull(field).$ref?.endsWith(RATE_LIMIT) ?? false;
}

function resolve(original: Schema): Schema {
  const schema = withoutNull(original);
  const name = schema.$ref?.replace("#/$defs/", "");
  if (name === undefined) return schema;
  const definition = SPEC.$defs[name];
  if (definition === undefined) throw new Error(`The schema of the spec has no type ${name}`);
  return definition;
}

function typeName(property: Schema, key: string): Markup {
  if (isRateLimit(property)) return html`<a href="#rate_limits">rate limit</a>`;
  if (isTable(property)) return html`<a href="#${key}">table</a>`;
  const schema = resolve(property);
  if (schema.oneOf !== undefined) {
    const [only] = schema.oneOf;
    return schema.oneOf.length === 1 ? html`always "${only?.const}"` : html`one of the values`;
  }
  if (schema.type === "array") return html`list of ${resolve(schema.items ?? {}).type as string}s`;
  if (schema.type === "object") return html`table`;
  const pattern = PATTERNS.find(([expression]) => expression.test(schema.pattern ?? ""));
  return html`${pattern?.[1] ?? [schema.type ?? "any value"].flat().join(" or ")}`;
}

/** Describes the default and the range of a value, with a comma before each of them. */
export function limits(original: Schema): string {
  const schema = { ...original, ...withoutNull(original) };
  const { minimum, maximum } = schema;
  const parts: string[] = [];
  if (original.default !== undefined && original.default !== null) {
    parts.push(`default ${JSON.stringify(original.default)}`);
  }
  if (minimum !== undefined && maximum !== undefined) parts.push(`${minimum} to ${maximum}`);
  else if (minimum) parts.push(`at least ${minimum}`);
  else if (maximum !== undefined) parts.push(`at most ${maximum}`);
  return parts.map((part) => `, ${part}`).join("");
}
