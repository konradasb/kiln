//! Templates for HTML. The tag `html` escapes every value that is not markup already, so text from
//! a document or from a benchmark file cannot become an element.

/** Text that is valid HTML. */
export class Markup {
  readonly text: string;

  constructor(text: string) {
    this.text = text;
  }

  toString(): string {
    return this.text;
  }
}

/** A value in a template. `undefined` and `false` add nothing. */
export type Content = Markup | string | number | undefined | false | readonly Content[];

/** Builds markup from a template literal. */
export function html(strings: TemplateStringsArray, ...values: Content[]): Markup {
  const parts = strings.map((text, index) => text + toHtml(values[index]));
  return new Markup(parts.join(""));
}

/** Escapes text for an element or a quoted attribute. */
export function escapeHtml(text: string): string {
  return text
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

/** Returns the text of an HTML fragment without its elements. */
export function textOf(markup: string): string {
  return markup
    .replace(/<[^>]*>/g, "")
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&quot;", '"')
    .replaceAll("&#39;", "'")
    .replaceAll("&amp;", "&");
}

function toHtml(value: Content): string {
  if (value === undefined || value === false) return "";
  if (value instanceof Markup) return value.text;
  if (typeof value === "string") return escapeHtml(value);
  if (typeof value === "number") return String(value);
  return value.map(toHtml).join("");
}
