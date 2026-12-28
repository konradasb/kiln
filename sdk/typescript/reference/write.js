/**
 * Writes the reference documentation of this package, as one Markdown page.
 *
 * Run it after a change of the public API: `cargo xtask generate-sdk-reference`. With `--check`,
 * it fails if the page is out of date. In both cases, it fails if a public item has no comment, or
 * if a link in a comment has no target.
 *
 * This is a package of its own, because TypeDoc requires an older version of the TypeScript
 * compiler than the SDK.
 */

import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { Application, Converter, ReflectionKind } from "typedoc";

const PACKAGE = resolve(import.meta.dirname, "..");
const PAGE = resolve(PACKAGE, "../../docs/sdk/typescript.md");

const HEADER = `<!-- Written by sdk/typescript/reference. Do not edit. -->

# TypeScript SDK reference

All public classes, interfaces and functions of the [TypeScript SDK](../../sdk/typescript/README.md).
The [guide](README.md) shows the main tasks.

`;

const page = await generate();
if (!process.argv.includes("--check")) {
  await writeFile(PAGE, page);
} else if ((await readFile(PAGE, "utf8")) !== page) {
  console.error("docs/sdk/typescript.md is out of date: run cargo xtask generate-sdk-reference");
  process.exitCode = 1;
}

/** Returns the page. */
async function generate() {
  const directory = await mkdtemp(join(tmpdir(), "kiln-reference-"));
  try {
    const body = await render(directory);
    const headings = findHeadings(body);
    verifyLinks(body, headings);
    const introduction = body.indexOf("## Classes");
    return HEADER + body.slice(0, introduction) + index(headings) + body.slice(introduction);
  } finally {
    await rm(directory, { recursive: true });
  }
}

/** Returns the Markdown of TypeDoc, which it writes to a directory. */
async function render(directory) {
  const application = await Application.bootstrapWithPlugins({
    entryPoints: [join(PACKAGE, "src/index.ts")],
    tsconfig: join(PACKAGE, "tsconfig.package.json"),
    // The compiler looks for types next to the sources, and the tools are in this package.
    compilerOptions: { typeRoots: [join(import.meta.dirname, "node_modules/@types")] },
    plugin: ["typedoc-plugin-markdown"],
    outputs: [{ name: "markdown", path: directory }],
    logLevel: "Warn",
    readme: "none",
    router: "module",
    // Line numbers would change the page with every change of the code.
    disableSources: true,
    excludeInternal: true,
    excludePrivate: true,
    excludeExternals: true,
    hidePageHeader: true,
    hidePageTitle: true,
    hideBreadcrumbs: true,
    parametersFormat: "table",
    interfacePropertiesFormat: "table",
    classPropertiesFormat: "table",
    typeDeclarationFormat: "table",
    validation: { notExported: true, invalidLink: true, notDocumented: true },
    requiredToBeDocumented: Object.keys(ReflectionKind).filter((kind) =>
      ["Class", "Interface", "Function", "Method", "Property", "TypeAlias", "Variable"].includes(
        kind,
      ),
    ),
    treatWarningsAsErrors: true,
    treatValidationWarningsAsErrors: true,
  });
  application.converter.on(Converter.EVENT_RESOLVE_BEGIN, (context) => {
    // A subclass would repeat all members of its base class. Its section links to the base class.
    for (const one of context.project.getReflectionsByKind(ReflectionKind.ClassMember)) {
      if (one.inheritedFrom !== undefined) {
        context.project.removeReflection(one);
      }
    }
  });
  const project = await application.convert();
  if (project === undefined) {
    throw new Error("the sources have errors");
  }
  application.validate(project);
  await application.generateOutputs(project);
  if (application.logger.hasErrors() || application.logger.hasWarnings()) {
    throw new Error("the documentation is incomplete");
  }
  return readFile(join(directory, "README.md"), "utf8");
}

/** Returns the headings by their anchor on GitHub, with their level and text. */
function findHeadings(markdown) {
  const headings = new Map();
  const uses = new Map();
  const withoutCode = markdown.replaceAll(/^```.*?^```$/gms, "");
  for (const [, marks, escaped] of withoutCode.matchAll(/^(#+) (.*)$/gm)) {
    const text = escaped.replaceAll("\\", "");
    const slug = text
      .toLowerCase()
      .replaceAll(/[^\w\- ]/g, "")
      .replaceAll(" ", "-");
    const count = uses.get(slug) ?? 0;
    uses.set(slug, count + 1);
    headings.set(count === 0 ? slug : `${slug}-${count}`, { level: marks.length, text });
  }
  return headings;
}

/** Fails if a link has no target, or leads to a heading with another name. */
function verifyLinks(markdown, headings) {
  for (const [link, text, anchor] of markdown.matchAll(/\[([^[\]]+)\]\(#([^)]+)\)/g)) {
    if (markdown.includes(`<a id="${anchor}"></a>`)) {
      continue;
    }
    const name = text.replaceAll("`", "").split(".").at(-1);
    const heading = headings.get(anchor);
    if (heading === undefined || !isNamed(heading.text, name)) {
      throw new Error(`wrong link: ${link}`);
    }
  }
}

/** Returns whether a heading is that of an item. The heading of each constructor is capitalised. */
function isNamed(heading, name) {
  return heading.replace(/\(.*/, "").toLowerCase() === name.toLowerCase();
}

/** Returns a list of all items, with the methods of each class. */
function index(headings) {
  const lines = ["## Index", ""];
  for (const [anchor, { level, text }] of headings) {
    const link = `[\`${text}\`](#${anchor})`;
    if (level === 2) {
      lines.push("", `**${text}**`, "");
    } else if (level === 3) {
      lines.push(`- ${link}`);
    } else if (level === 5 && text.endsWith("()")) {
      const line = lines.pop();
      lines.push(line + (line.includes(": ") ? ", " : ": ") + link);
    }
  }
  return `${lines.join("\n")}\n\n`;
}
