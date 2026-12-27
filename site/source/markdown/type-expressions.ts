//! Types in the references of the SDKs, such as `Promise<Vm>`. The generator of the reference writes
//! each name as code of its own and the brackets as text, because only then can a name be a link.

/** A paragraph or a cell. */
const BLOCK = /<(p|td)>(.*?)<\/\1>/g;

/** The names of a type: code, with or without a link around it. */
const NAMES = /<a [^>]*>(?=<code>)|(?<=<\/code>)<\/a>|<code>[^<]*<\/code>/g;

/** The text between the names of a type. */
const PUNCTUATION = /^(?:readonly|&lt;|&gt;|&amp;|[\s,|[\]])*$/;

/** Writes a type as one piece of code, in which the names keep their links. */
export function joinTypes(html: string): string {
  return html.replace(BLOCK, (block, element: string, content: string) => {
    const punctuation = content.replace(NAMES, "");
    const isType = /&lt;|&amp;|[|[]/.test(punctuation) && PUNCTUATION.test(punctuation);
    return isType
      ? `<${element}><code>${content.replace(/<\/?code>/g, "")}</code></${element}>`
      : block;
  });
}
