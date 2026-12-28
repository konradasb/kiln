# 0184: Reference documentation of the SDKs

**Context.** The SDKs for Go, Python and TypeScript had doc comments and one README each. A reader
without the package installed had no reference: pkg.go.dev shows only public repositories, and the
other two packages are not published. No check found a public item without a comment.

**Choice.** `docs/sdk` contains a guide, and one generated Markdown page for each SDK. GitHub
renders the pages, even while the repository is private. `cargo xtask generate-sdk-reference` writes
them, and `cargo xtask check` fails if a page is out of date, if a public item has no comment, or if
a link has no target.

- **Go:** a program of about 300 lines with `go/doc` of the standard library.
- **Python:** a program of about 300 lines with [griffe](https://mkdocstrings.github.io/griffe/),
  which parses the code and the docstrings.
- **TypeScript:** [TypeDoc](https://typedoc.org) with its Markdown plugin. TypeDoc 0.28 does not
  support TypeScript 7, so it is in a package of its own with TypeScript 5.9.
- **Guide:** the prose is written by hand. The code is copied from programs in the lab tests of each
  SDK, which run with real guests.

All of these are tools for development. The SDKs still have no dependencies.

**Results.** The first run found four Go fields and two TypeScript properties without a comment, and
four internal types in public signatures or exports. `MigrateVm` and `UseMergedLayer`, which no
release contains, are internal now.

**Cost.** A change of the public API also changes a generated page. The pages have about 400 KB in
total.

**Rejected.**

- *gomarkdoc:* its links contain line numbers, so each change of the code would change the page. It
  also adds a Git client and an SSH client to the dependencies of the checks.
- *griffe2md:* it does not resolve the Sphinx roles of the docstrings, and the page had twice the
  size, with a heading for each field.
- *pdoc, and a website for each language:* they need hosting. A website for all documentation is a
  separate task, and can include these pages.
