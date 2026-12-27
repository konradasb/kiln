# 0018: Error codes and their documentation page

**Context.** Users need stable error codes that state what failed, why and how to fix it, a
`kiln explain` command, and documentation for each code.

**Choice.**

- `docs/errors.md` is the single source of all error texts. `kiln-error-codes` embeds the page and
  looks up the section for a code. `kiln explain` therefore works offline and cannot diverge from
  the page.
- There is one page for all codes, not one per code. The URL in an API error points to a heading,
  and a user who does not know the code can search the page.
- The crate defines the codes as an enum, so an error can carry only a code that exists. A test
  fails if a code has no section or a section has no code.
- Codes are reserved for errors that a user can act on. The library crates keep their own error
  types without codes. The layers that compose these crates, namely spec validation and the VMM,
  assign the code to each error.
- A code is added together with the feature that first reports it.
