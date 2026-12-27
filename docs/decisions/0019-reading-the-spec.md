# 0019: Spec parsing and validation

**Context.** `docs/INTERFACE.md` requires a single spec for files, flags and the API, and errors that
name the offending field and the closest known field. `serde_json` and `toml` report errors only as
free-form text of their own, and `serde_json` does not say which field is at fault.

**Choice.**

- TOML and JSON are first parsed into a tree of values. Kiln's own 200-line deserialiser then converts
  the tree into types. Its errors carry the path to the field, which the API sends as a JSON Pointer,
  and serde's structured information about the error. Nothing parses error message text.
- The types contain only the fields that Kiln can act on. Each feature adds its own. Accepting and
  ignoring a field would be worse than rejecting it as unknown.
- Parsing and validation are separate steps. A file may omit the kernel if a flag supplies it.
- `resolve_paths` names every field of the spec, so adding a field causes a compile error until its
  path handling has been considered.
- `schemars` generates the JSON Schema from the same types. It will also generate the API's OpenAPI
  document. `docs/vm.schema.json` is a checked-in copy for editors to reference, and a test keeps it
  up to date.

**Dependencies.** `toml` without serialisation support, `schemars`, and `strsim`, which `clap`
already depends on.

**Cost.** An error in a TOML file names the field but not the line, unless the file is not valid TOML
at all. The field name is enough to locate the error.
