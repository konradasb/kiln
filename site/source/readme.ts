//! Writes the image of the README that is generated from a drawing of the site.

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { LAYERS_IMAGE, renderLayersImage } from "./readme/layers-image.ts";
import { REPOSITORY_DIRECTORY } from "./repository.ts";

writeFileSync(join(REPOSITORY_DIRECTORY, LAYERS_IMAGE), renderLayersImage());
console.log(`Wrote ${LAYERS_IMAGE}`);
