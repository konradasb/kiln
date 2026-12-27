import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

const STYLES = join(import.meta.dirname, "../source/styles");

test("A hovered link or button that changes its background also has a text colour", () => {
  // A hovered link is dark on orange. If a rule changes only the orange, dark text can remain on a
  // dark page.
  for (const file of readdirSync(STYLES)) {
    const css = readFileSync(join(STYLES, file), "utf8").replaceAll(/\/\*.*?\*\//gs, "");
    for (const [, selector = "", body = ""] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const isHovered = selector
        .split(",")
        .some((part) => /^(?!.*:(has|is)\().*:hover$/.test(part.trim()));
      if (!isHovered || !/^\s*background/m.test(body)) continue;
      assert.match(body, /^\s*color:/m, `${file}: ${selector.trim()}`);
    }
  }
});
