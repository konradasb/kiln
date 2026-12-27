//! Text that must not be on two lines: numbers with their units, programs with their versions, and
//! short names in code.

import { textOf } from "./html.ts";

/**
 * Elements whose text stays as it is, except for short code; other elements; a number before a unit;
 * a development version, a combination of keys, an error code or a type of a server; and a program or a release before its version.
 */
const PATTERN =
  /<(pre|code|script|style|svg)\b[^>]*>([\s\S]*?)<\/\1>|<[^>]*>|(\d) (?=(?:[mnµ]s|s|[KMGT]iB|[KMG]B|[GM]Hz|[GM]bit\/s|vCPUs?|CPUs?|VMs?|VMs\/s)(?![\w/]))|(Kiln \d[\d.]*-\w+|\bCtrl-\w+|\bKILN-E\d{4}|\b[a-z]\d\w*\.[a-z]+-\w+)|(Kiln|Firecracker|Hypervisor|[Rr]elease|from) (?=\d)/g;

/** The name of a flag, which browsers would break after its hyphens. */
const FLAG = /(?<=[> ])--[a-z][a-z-]*/g;

/** The end of a path, such as `merged-layer`, if browsers would break it after its hyphen. */
const LAST_SEGMENT = /(?<=\}\/)[a-z]+-[a-z]+(?=<)/g;

/** The number of characters of code in a line of a phone. */
const PHONE_LINE = 30;

/** Code that fits into a line of a phone, and that contains a place at which browsers break lines. */
const SHORT_CODE = /^(?=.*[\s?/-]).{1,22}$/;

/**
 * Replaces the space in such pairs in the text of a page by a no-break space. Browsers also break
 * lines after a hyphen, so a name with a hyphen and short code need a class.
 */
export function keepTogether(markup: string): string {
  return markup.replace(
    PATTERN,
    (match, element?: string, text = "", digit?: string, hyphenated?: string, program?: string) => {
      if (element === "code" && SHORT_CODE.test(textOf(text))) {
        return match.replace("<code", '<code class="unbroken"');
      }
      // A long list or path without spaces has no other place to break.
      if (element === "code" && !text.includes("<")) {
        const places =
          text.length > PHONE_LINE && !text.includes(" ") ? /,(?=\S)|(?<=\w)\/(?=\w)/g : /,(?=\S)/g;
        return match
          .replace(places, "$&<wbr>")
          .replace(FLAG, '<span class="unbroken">$&</span>')
          .replace(LAST_SEGMENT, '<wbr><span class="unbroken">$&</span>');
      }
      if (hyphenated !== undefined) return `<span class="unbroken">${hyphenated}</span>`;
      const start = digit ?? program;
      return start === undefined ? match : `${start}\u00a0`;
    },
  );
}
