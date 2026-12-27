//! The check has to find what it promises to find.

import assert from "node:assert/strict";
import { test } from "node:test";
import { findPrivateNames, findProblems } from "../source/check.ts";

const isFile = (path: string) => path === "assets/logo.svg";

function problemsOf(html: string): string[] {
  const other = { path: "docs/", html: '<h1 id="title">Documentation</h1>' };
  return findProblems([{ path: "docs/forks/", html }, other], isFile);
}

test("Correct links have no problems", () => {
  const html =
    '<a href="../#title">1</a><img src="../../assets/logo.svg"><a href="https://example.com/">2</a>';
  assert.deepEqual(problemsOf(html), []);
});

test("Broken links and anchors are problems", () => {
  assert.deepEqual(problemsOf('<a href="../missing/">1</a><a href="../#missing">2</a>'), [
    "/docs/forks/: broken link ../missing/",
    "/docs/forks/: missing anchor ../#missing",
  ]);
});

test("Requests to other hosts are problems", () => {
  assert.equal(problemsOf('<script src="https://example.com/a.js"></script>').length, 1);
  assert.equal(problemsOf('<style>@import "https://example.com/a.css"</style>').length, 1);
});

test("Mentions of private hosts are problems", () => {
  const pages = [
    { path: "a/", html: "on compute2" },
    { path: "b/", html: "computes" },
  ];
  assert.deepEqual(findPrivateNames(pages), ["/a/: mentions a private host"]);
});
