//! The commands of the main page that build and check Kiln.

import assert from "node:assert/strict";
import { test } from "node:test";
import { COMMANDS } from "../source/pages/main-page/open-source.ts";
import { readRepositoryFile } from "../source/repository.ts";

test("The development tasks of the main page exist", () => {
  const program = readRepositoryFile("crates/xtask/src/main.rs");
  const tasks = [...COMMANDS.matchAll(/cargo xtask (\w+)/g)].map(([, task = ""]) => task);
  assert.equal(tasks.length, 3);
  for (const task of tasks) {
    const variant = task.replace(/^\w/, (letter) => letter.toUpperCase());
    assert.match(program, new RegExp(`^ {4}${variant}\\b`, "m"));
  }
});
