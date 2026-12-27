"""Writes the models of this package from the documents of Kiln's API.

Run it after a change of the API: ``python3 sdk/python/generate.py``. A test fails until then.
"""

import json
import re
import textwrap
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
MODELS = Path(__file__).resolve().parent / "src/kiln/_models.py"
WIDTH = 100

Schema = dict[str, Any]

HEADER = '''"""The documents of Kiln's API, and its error codes.

Written by ``generate.py`` from ``docs/openapi.json``. Do not edit.
"""

from dataclasses import dataclass, field
from datetime import datetime
from typing import Any

from ._words import Word
'''


def main() -> None:
    """Writes the module."""
    MODELS.write_text(generate())


def generate() -> str:
    """Returns the module."""
    document = json.loads((ROOT / "docs/openapi.json").read_text())
    schemas: dict[str, Schema] = dict(document["components"]["schemas"])
    codes = (ROOT / "crates/kiln-error-codes/src/lib.rs").read_text()
    parts = [HEADER, error_codes(codes)]
    enums = {name for name, schema in schemas.items() if is_enum(schema)}
    event = schemas["Event"]
    schemas["EventType"] = {
        "description": "What happened to a VM.",
        "oneOf": [
            {**one["properties"]["type"], "description": one["description"]}
            for one in event["oneOf"]
        ],
    }
    schemas["Event"] = one_event(event)
    # It is the only document in another one that has no name.
    boot = schemas["VmSpec"]["properties"]["boot"]
    schemas["BootSpec"] = {**boot}
    schemas["VmSpec"]["properties"]["boot"] = {
        "$ref": "#/components/schemas/BootSpec",
        "description": boot["description"],
    }
    enums.add("EventType")
    parts += [enum(name, schemas[name]) for name in sorted(enums)]
    documents = {name: schema for name, schema in schemas.items() if name not in enums}
    parts += [document_class(name, documents[name], enums) for name in in_order(documents)]
    return "\n\n".join(parts)


# What the fields of only some events say, for a reader who sees all fields together.
FIELDS_OF_EVENTS = {
    "size": (
        "How much memory the guest has, if it was resized, or how much memory and disks a "
        "snapshot is made of, if this is its progress."
    ),
    "stop": "How the VM ended, if it has.",
}


def one_event(schema: Schema) -> Schema:
    """Returns the schema of an event with the fields of every kind of event."""
    properties = dict(schema["properties"])
    properties["type"] = {
        "$ref": "#/components/schemas/EventType",
        "description": "What happened.",
    }
    for one in schema["oneOf"]:
        for name, value in one["properties"].items():
            if name != "type":
                description = value.get("description", "What came of it.")
                properties[name] = {
                    "anyOf": [value],
                    "description": FIELDS_OF_EVENTS.get(name, description),
                }
    required = [*schema["required"], "type"]
    return {**schema, "properties": properties, "required": required, "oneOf": []}


def is_enum(schema: Schema) -> bool:
    """Says whether a schema is a choice of words."""
    return any("const" in one for one in schema.get("oneOf", []))


def in_order(schemas: dict[str, Schema]) -> list[str]:
    """Returns the names of all documents, each after those that it has fields of."""
    order: list[str] = []

    def add(name: str) -> None:
        if name in schemas and name not in order:
            for used in re.findall(r"#/components/schemas/(\w+)", json.dumps(schemas[name])):
                add(used)
            order.append(name)

    for name in sorted(schemas):
        add(name)
    return order


def error_codes(source: str) -> str:
    """Returns the class with the error codes."""
    source = source[source.index("error_codes! {\n") :]
    source = source[: source.index("\n}")]
    lines = [
        "class ErrorCode(Word):",
        *docstring("The codes of what can go wrong. A code never changes its meaning.", 4),
    ]
    for description, name, number in re.findall(r"((?: +///[^\n]*\n)+) +(\w+) = (\d+),", source):
        words = re.sub(r"(?<=[a-z])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "_", name).upper()
        lines += ["", f'    {words} = "KILN-E{int(number):04}"']
        lines += docstring(description.replace("///", ""), 4)
    return "\n".join([*lines, ""])


def enum(name: str, schema: Schema) -> str:
    """Returns the class of a choice."""
    lines = [f"class {name}(Word):", *docstring(schema["description"], 4)]
    for one in schema["oneOf"]:
        lines += ["", f'    {word(one["const"])} = "{one["const"]}"']
        lines += docstring(one["description"], 4)
    return "\n".join([*lines, ""])


def word(value: str) -> str:
    """Returns the name of one of the words of a choice."""
    return value.replace("-", "_").upper()


def document_class(name: str, schema: Schema, enums: set[str]) -> str:
    """Returns the class of a document."""
    lines = [
        "@dataclass(kw_only=True, slots=True)",
        f"class {name}:",
        *docstring(schema["description"], 4),
    ]
    required = schema.get("required", [])
    for field_name, value in schema["properties"].items():
        kind = python_type(value, enums)
        if field_name not in required:
            default = python_default(value, enums)
            kind += " | None = None" if default is None else f" = {default}"
        lines += ["", f"    {field_name}: {kind}", *docstring(value["description"], 4)]
    return "\n".join([*lines, ""])


def python_type(schema: Schema, enums: set[str]) -> str:
    """Returns the type of a field, without the None of one that may be left out."""
    if "anyOf" in schema:
        return python_type(schema["anyOf"][0], enums)
    if "$ref" in schema:
        return referred(schema)
    kind = schema["type"]
    if isinstance(kind, list):
        kind = kind[0]
    if kind == "array":
        return f"list[{python_type(schema['items'], enums)}]"
    if kind == "object":
        return python_dictionary(schema, enums)
    if schema.get("format") == "date-time":
        return "datetime"
    return {"string": "str", "integer": "int", "boolean": "bool"}[kind]


def python_default(schema: Schema, enums: set[str]) -> str | None:
    """Returns the default of a field that may be left out, unless it is None."""
    kind = schema.get("type")
    if "$ref" in schema and referred(schema) not in enums:
        return f"field(default_factory={referred(schema)})"
    if kind == "array":
        return "field(default_factory=list)"
    if kind == "object":
        return "field(default_factory=dict)"
    if "default" not in schema:
        return None
    default = schema["default"]
    if "$ref" in schema:
        return f"{referred(schema)}.{word(default)}"
    return f'"{default}"' if kind == "string" else repr(default)


def referred(schema: Schema) -> str:
    """Returns the name of the schema that this one refers to."""
    return str(schema["$ref"]).rsplit("/", 1)[1]


def python_dictionary(schema: Schema, enums: set[str]) -> str:
    """Returns the type of a field that is a dictionary."""
    if patterns := schema.get("patternProperties"):
        ((pattern, value),) = patterns.items()
        key = {r"^\d+$": "int"}[pattern]
    else:
        key, value = "str", schema["additionalProperties"]
    if value is True:
        return f"dict[{key}, Any]"
    return f"dict[{key}, {python_type(value, enums)}]"


def docstring(text: str, indent: int) -> list[str]:
    """Returns a description as a docstring."""
    paragraphs = [" ".join(part.split()) for part in text.split("\n\n")]
    first, *rest = [part.replace("`", "``") for part in paragraphs]
    margin = " " * indent
    one_line = f'{margin}"""{first}"""'
    if not rest and len(one_line) <= WIDTH:
        return [one_line]
    summary, found, more = first.partition(". ")
    if found:
        summary, rest = summary + ".", [more, *rest]
    lines = textwrap.wrap(f'"""{summary}', WIDTH - indent, break_on_hyphens=False)
    for part in rest:
        lines += ["", *textwrap.wrap(part, WIDTH - indent, break_on_hyphens=False)]
    return [margin + line if line else "" for line in [*lines, '"""']]


if __name__ == "__main__":
    main()
