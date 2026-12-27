//! The invitation to Slack.

import assert from "node:assert/strict";
import { test } from "node:test";
import { readRepositoryFile, SLACK_URL } from "../source/repository.ts";

test("The website and the documents have the same invitation to Slack", () => {
  for (const path of ["README.md", "CONTRIBUTING.md", ".github/ISSUE_TEMPLATE/config.yml"]) {
    const invitations = readRepositoryFile(path).match(/https:\/\/join\.slack\.com\/[\w/-]+/g);
    assert.deepEqual([...new Set(invitations)], [SLACK_URL], path);
  }
});
