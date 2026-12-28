/**
 * Writes the types of the API's documents, and what the client checks of them, from
 * `docs/openapi.json`.
 *
 * Run it after a change of the API: `npm run generate`. A test fails until then.
 */

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import type { DocumentShape, Shape } from "./src/checked-document.js";

/** The part of JSON Schema that the document uses. */
interface Schema {
  $ref?: string;
  additionalProperties?: boolean | Schema;
  anyOf?: Schema[];
  const?: string;
  description?: string;
  items?: Schema;
  oneOf?: Schema[];
  patternProperties?: Record<string, Schema>;
  properties?: Record<string, Schema>;
  required?: string[];
  type?: string | string[];
}

type Schemas = Record<string, Schema>;

const WIDTH = 100;

/** The documents that the client receives. Only those are checked. */
const RECEIVED = [
  "BalloonStatus",
  "Dump",
  "Event",
  "Forks",
  "LayerCounts",
  "Problem",
  "ReclaimedMemory",
  "Snapshot",
  "Version",
  "Vm",
  "VmList",
  "WorkingSet",
];

const HEADER = "Written by `generate.ts` from `docs/openapi.json`. Do not edit.";

/** The generated files, by their paths in the package. */
export interface GeneratedFiles {
  "src/documents.ts": string;
  "src/shapes.ts": string;
}

/** Returns the generated files. `repository` is the directory of the repository. */
export function generate(repository: string): GeneratedFiles {
  const openapi = JSON.parse(readFileSync(join(repository, "docs/openapi.json"), "utf8"));
  const schemas: Schemas = openapi.components.schemas;
  nameBootSpec(schemas);
  const codes = readFileSync(join(repository, "crates/kiln-error-codes/src/lib.rs"), "utf8");
  const names = Object.keys(schemas).sort();
  const types = names.map((name) => typeDeclaration(name, schemas[name] ?? {}));
  return {
    "src/documents.ts": [
      `/**\n * The documents of Kiln's API, and its error codes.\n *\n * ${HEADER}\n */\n`,
      errorCodes(codes),
      ...types,
    ].join("\n"),
    "src/shapes.ts": shapes(schemas),
  };
}

/** Gives a name to the only nested document without one. */
function nameBootSpec(schemas: Schemas): void {
  const properties = schemas.VmSpec?.properties;
  const boot = properties?.boot;
  if (properties === undefined || boot === undefined) {
    throw new Error("the API has no VmSpec.boot");
  }
  schemas.BootSpec = boot;
  properties.boot = {
    $ref: "#/components/schemas/BootSpec",
    description: boot.description ?? "",
  };
}

/** Returns the object with the error codes, and its type. */
function errorCodes(source: string): string {
  const start = source.indexOf("error_codes! {\n");
  const list = source.slice(start, source.indexOf("\n}", start));
  const lines = [
    ...comment("The codes of what can go wrong. A code never changes its meaning.", 0),
    "export const ErrorCode = {",
  ];
  for (const [, description = "", name, number = ""] of list.matchAll(
    /((?: +\/\/\/[^\n]*\n)+) +(\w+) = (\d+),/g,
  )) {
    lines.push(...comment(description.replaceAll("///", ""), 2));
    lines.push(`  ${name}: "KILN-E${number.padStart(4, "0")}",`);
  }
  lines.push("} as const;", "", "/** One of the error codes. */");
  lines.push("export type ErrorCode = (typeof ErrorCode)[keyof typeof ErrorCode];", "");
  return lines.join("\n");
}

/** Returns the declaration of a type. */
function typeDeclaration(name: string, schema: Schema): string {
  const description = schema.description ?? "";
  if (isWords(schema)) {
    const words = schema.oneOf ?? [];
    const list = words.map((word) => `- \`"${word.const}"\`: ${word.description}`);
    return [
      ...comment(`${description}\n\n${list.join("\n\n")}`, 0),
      `export type ${name} =`,
      `${words.map((word) => `  | "${word.const}"`).join("\n")};`,
      "",
    ].join("\n");
  }
  const variants = variantsOf(schema);
  if (variants.length === 0) {
    const body = fields(schema, 2);
    return [...comment(description, 0), `export interface ${name} {`, ...body, "}", ""].join("\n");
  }
  const lines = [...comment(description, 0), `export type ${name} = {`, ...fields(schema, 2)];
  lines.push("} & (");
  for (const variant of variants) {
    // Each has only a type and what belongs to it, so the description is that of the type.
    const { type, ...others } = variant.properties ?? {};
    const properties = { type: { ...type, description: variant.description ?? "" }, ...others };
    lines.push("  | {", ...fields({ ...variant, properties }, 6), "    }");
  }
  return [...lines, ");", ""].join("\n");
}

/** Says whether a schema is a choice of words. */
function isWords(schema: Schema): boolean {
  return schema.oneOf?.some((one) => one.const !== undefined) ?? false;
}

/** Returns the kinds of a document that has several, each with fields of its own. */
function variantsOf(schema: Schema): Schema[] {
  return schema.oneOf?.filter((one) => one.properties !== undefined) ?? [];
}

/** Returns the fields of a document. */
function fields(schema: Schema, indent: number): string[] {
  const margin = " ".repeat(indent);
  return Object.entries(schema.properties ?? {}).flatMap(([name, value]) => {
    const mark = schema.required?.includes(name) ? "" : "?";
    const description = value.description === undefined ? [] : comment(value.description, indent);
    return [...description, `${margin}${name}${mark}: ${typeOf(value)};`];
  });
}

/** Returns the type of a value. */
function typeOf(schema: Schema): string {
  const { base, isNullable } = withoutNull(schema);
  return isNullable ? `${typeOf(base)} | null` : typeOfBase(base);
}

/** Returns the type of a value that is not null. */
function typeOfBase(schema: Schema): string {
  if (schema.$ref !== undefined) {
    return referred(schema.$ref);
  }
  if (schema.const !== undefined) {
    return `"${schema.const}"`;
  }
  switch (schema.type) {
    case "string":
    case "boolean":
      return schema.type;
    case "integer":
      return "number";
    case "array":
      return `${typeOf(itemsOf(schema))}[]`;
    case "object":
      return `Record<string, ${typeOfValues(schema)}>`;
    default:
      throw new Error(`no type for ${JSON.stringify(schema)}`);
  }
}

/** Returns the type of the values of a map. */
function typeOfValues(schema: Schema): string {
  const values = valuesOf(schema);
  return values === undefined ? "unknown" : typeOf(values);
}

/** Returns a schema without the possibility of null. */
function withoutNull(schema: Schema): { base: Schema; isNullable: boolean } {
  if (schema.anyOf !== undefined) {
    const [base, other] = schema.anyOf;
    if (base === undefined || other?.type !== "null") {
      throw new Error(`no type for ${JSON.stringify(schema)}`);
    }
    return { base, isNullable: true };
  }
  if (Array.isArray(schema.type)) {
    const [type = "", other] = schema.type;
    if (other !== "null") {
      throw new Error(`no type for ${JSON.stringify(schema)}`);
    }
    return { base: { ...schema, type }, isNullable: true };
  }
  return { base: schema, isNullable: false };
}

/** Returns the schema of the items of an array. */
function itemsOf(schema: Schema): Schema {
  if (schema.items === undefined) {
    throw new Error(`no items in ${JSON.stringify(schema)}`);
  }
  return schema.items;
}

/** Returns the schema of the values of a map, or undefined if they can be anything. */
function valuesOf(schema: Schema): Schema | undefined {
  const [values] = Object.values(schema.patternProperties ?? {});
  if (values !== undefined) {
    return values;
  }
  if (typeof schema.additionalProperties === "object") {
    return schema.additionalProperties;
  }
  if (schema.additionalProperties !== true) {
    throw new Error(`no values in ${JSON.stringify(schema)}`);
  }
  return undefined;
}

/** Returns the name of the schema that a reference leads to. */
function referred(reference: string): string {
  return reference.slice(reference.lastIndexOf("/") + 1);
}

/** Returns the module with the shapes of all documents that the client receives. */
function shapes(schemas: Schemas): string {
  const found = new Map<string, DocumentShape>();
  const waiting = [...RECEIVED];
  const shapeOf = (schema: Schema): Shape => {
    const { base, isNullable } = withoutNull(schema);
    return isNullable ? { nullable: shapeOf(base) } : shapeOfBase(base);
  };
  const shapeOfBase = (schema: Schema): Shape => {
    if (schema.$ref !== undefined) {
      const document = referred(schema.$ref);
      if (isWords(schemas[document] ?? {})) {
        return "string";
      }
      waiting.push(document);
      return { document };
    }
    if (schema.type === "array") {
      return { array: shapeOf(itemsOf(schema)) };
    }
    if (schema.type === "object") {
      const values = valuesOf(schema);
      return { map: values === undefined ? "any" : shapeOf(values) };
    }
    if (schema.type === "string" || schema.type === "integer" || schema.type === "boolean") {
      return schema.type;
    }
    throw new Error(`no shape for ${JSON.stringify(schema)}`);
  };
  const fieldShapes = (schema: Schema) => ({
    required: schema.required ?? [],
    fields: Object.fromEntries(
      Object.entries(schema.properties ?? {}).map(([name, value]) => [name, shapeOf(value)]),
    ),
  });
  for (let name = waiting.pop(); name !== undefined; name = waiting.pop()) {
    if (found.has(name)) {
      continue;
    }
    const schema = schemas[name] ?? {};
    const shape: DocumentShape = fieldShapes(schema);
    found.set(name, shape);
    const variants = variantsOf(schema);
    if (variants.length > 0) {
      shape.variants = Object.fromEntries(
        variants.map((variant) => [variant.properties?.type?.const, fieldShapes(variant)]),
      );
    }
  }
  const documents = Object.fromEntries([...found].sort(([a], [b]) => (a < b ? -1 : 1)));
  return [
    `/**\n * What the client checks of the documents that it receives.\n *\n * ${HEADER}\n */\n`,
    'import type { DocumentShape } from "./checked-document.js";\n',
    "/** The shapes, by the names of the documents. */",
    `export const SHAPES: Record<string, DocumentShape> = ${JSON.stringify(documents, null, 2)};\n`,
  ].join("\n");
}

/** Returns a description as a comment. */
function comment(text: string, indent: number): string[] {
  const margin = " ".repeat(indent);
  const paragraphs = text.split(/\n\s*\n/).map((part) => part.trim().split(/\s+/).join(" "));
  const [first = ""] = paragraphs;
  const oneLine = `${margin}/** ${first} */`;
  if (paragraphs.length === 1 && oneLine.length <= WIDTH) {
    return [oneLine];
  }
  const lines = paragraphs.flatMap((paragraph, position) => {
    const isListed = paragraph.startsWith("- ") && paragraphs[position - 1]?.startsWith("- ");
    const wrapped = wrap(paragraph, WIDTH - indent - 3);
    return position === 0 || isListed ? wrapped : ["", ...wrapped];
  });
  return [
    `${margin}/**`,
    ...lines.map((line) => (line === "" ? `${margin} *` : `${margin} * ${line}`)),
    `${margin} */`,
  ];
}

/** Breaks a paragraph into lines. Those after the first of a list item are indented. */
function wrap(paragraph: string, width: number): string[] {
  const indent = paragraph.startsWith("- ") ? "  " : "";
  const lines: string[] = [];
  let line = "";
  for (const word of paragraph.split(" ")) {
    if (line !== "" && line.length + 1 + word.length > width) {
      lines.push(line);
      line = indent + word;
    } else {
      line = line === "" ? word : `${line} ${word}`;
    }
  }
  return [...lines, line];
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const packageDirectory = join(import.meta.dirname, "..");
  const files = generate(join(packageDirectory, "../.."));
  for (const [path, content] of Object.entries(files)) {
    writeFileSync(join(packageDirectory, path), content);
  }
}
