//! The image of the README, which is generated from a drawing of the site.

import assert from "node:assert/strict";
import { test } from "node:test";
import { LAYERS_IMAGE, renderLayersImage } from "../source/readme/layers-image.ts";
import { readRepositoryFile } from "../source/repository.ts";

test("The image of the layers in the README is up to date", () => {
  const isCurrent = readRepositoryFile(LAYERS_IMAGE) === renderLayersImage();
  assert.ok(isCurrent, `${LAYERS_IMAGE} is out of date: run "npm run readme" in site/`);
});

test("The image needs no font and no other file", () => {
  const image = renderLayersImage();
  assert.doesNotMatch(image, /<text|<image|url\(|href/);
});
