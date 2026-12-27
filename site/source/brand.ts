//! Writes the files of the logo.

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { brandFiles } from "./brand/files.ts";
import { REPOSITORY_DIRECTORY } from "./repository.ts";

for (const [path, content] of brandFiles()) {
  writeFileSync(join(REPOSITORY_DIRECTORY, path), content);
  console.log(`Wrote ${path}`);
}
