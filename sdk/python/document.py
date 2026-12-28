"""Writes the reference documentation of this package, as one Markdown page.

Run it after a change of the public API: ``cargo xtask generate-sdk-reference``. A test fails
until then.
"""

import re
from collections.abc import Iterator
from pathlib import Path

import griffe

PACKAGE = Path(__file__).resolve().parent
PAGE = PACKAGE.parents[1] / "docs/sdk/python.md"

HEADER = """<!-- Written by sdk/python/document.py. Do not edit. -->

# Python SDK reference

All public classes and functions of the [Python SDK](../../sdk/python/README.md). The
[guide](README.md) shows the main tasks. The function `help()` of Python prints the same text.

"""


class MissingDocstringError(Exception):
    """Public items without a docstring."""


def main() -> None:
    """Writes the page."""
    PAGE.write_text(generate())


def generate() -> str:
    """Returns the page. Fails if a public item has no docstring."""
    module = griffe.load("kiln", search_paths=[str(PACKAGE / "src")], docstring_parser="google")
    if not isinstance(module, griffe.Module):
        raise TypeError("kiln is not a package")
    return Reference(module).render()


class Reference:
    """The page while it is written."""

    def __init__(self, module: griffe.Module) -> None:
        self.module = module
        self.lines: list[str] = []
        self.missing: list[str] = []
        # The class whose docstrings are written. They name its methods without the class.
        self.owner = ""
        names = [str(name) for name in module.exports or []]
        self.items = {name: resolved(module.members[name]) for name in names}

    def render(self) -> str:
        """Returns the page."""
        self.text(self.module, "")
        classes = {name: one for name, one in self.items.items() if isinstance(one, griffe.Class)}
        functions = {n: one for n, one in self.items.items() if isinstance(one, griffe.Function)}
        others = [name for name in self.items if name not in classes and name not in functions]
        self.lines += ["## Index", ""]
        self.lines += [f"- [`{name}()`](#{name})" for name in functions]
        for name, one in classes.items():
            methods = [f"[`.{m.name}()`](#{name}.{m.name})" for m in public_methods(one)]
            self.lines.append(
                f"- [`{name}`](#{name})" + (": " if methods else "") + ", ".join(methods)
            )
        self.lines.append("")
        self.lines += ["## Functions", ""]
        for name, function in functions.items():
            self.function(name, function, "###")
        self.lines += ["## Classes", ""]
        for name, one in classes.items():
            self.class_(name, one)
        if others:
            self.lines += ["## Constants and type aliases", ""]
        for name in others:
            self.heading("###", name, name)
            self.code(str(self.items[name].source).strip())
            self.text(self.items[name], name)
        if self.missing:
            raise MissingDocstringError(", ".join(self.missing))
        return HEADER + "\n".join(self.lines).rstrip() + "\n"

    def class_(self, name: str, one: griffe.Class) -> None:
        """Writes a class with its fields and methods."""
        self.owner = name
        self.heading("###", f"class {name}", name)
        constructor = one.members.get("__init__")
        bases = [str(base).split(".")[-1] for base in one.bases]
        if isinstance(constructor, griffe.Function):
            self.code(signature(name, constructor))
        elif bases:
            self.code(f"class {name}({', '.join(bases)})")
        self.text(one, name)
        attributes = [
            one_attribute
            for one_attribute in one.members.values()
            if isinstance(one_attribute, griffe.Attribute) and is_public(one_attribute)
        ]
        if attributes:
            self.lines += ["| Attribute | Type or value | Description |", "|---|---|---|"]
        for attribute in attributes:
            self.attribute(name, attribute)
        if attributes:
            self.lines.append("")
        for method in public_methods(one):
            self.function(f"{name}.{method.name}", method, "####")

    def attribute(self, owner: str, attribute: griffe.Attribute) -> None:
        """Writes a row of the table of attributes."""
        path = f"{owner}.{attribute.name}"
        if attribute.docstring is None:
            self.missing.append(path)
            return
        annotation = str(attribute.annotation or "").strip("\"'")
        kind = f"`{annotation}`" if annotation else ""
        if attribute.value is not None and "class-attribute" in attribute.labels:
            kind = f"`{attribute.value}`"
        description = " ".join(self.markdown(attribute.docstring.value).split())
        cells = [f'<a name="{path}"></a>`{attribute.name}`', kind, description]
        self.lines.append("| " + " | ".join(cell.replace("|", "\\|") for cell in cells) + " |")

    def function(self, path: str, function: griffe.Function, level: str) -> None:
        """Writes a function or a method."""
        self.heading(level, f"{path}()", path)
        self.code(signature(function.name, function))
        self.text(function, path)

    def heading(self, level: str, title: str, anchor: str) -> None:
        """Writes a heading with an anchor."""
        self.lines += [f'<a name="{anchor}"></a>', f"{level} {title}", ""]

    def code(self, text: str) -> None:
        """Writes Python code."""
        self.lines += ["```python", text, "```", ""]

    def text(self, item: griffe.Object, path: str) -> None:
        """Writes the docstring of an item."""
        if item.docstring is None:
            self.missing.append(path)
            return
        for section in item.docstring.parse("google"):
            match section:
                case griffe.DocstringSectionText():
                    self.lines += [self.markdown(section.value), ""]
                case griffe.DocstringSectionParameters():
                    self.lines += ["Parameters:", ""]
                    self.lines += [
                        f"- `{one.name}`: {self.one_line(one.description)}" for one in section.value
                    ]
                    self.lines.append("")
                case griffe.DocstringSectionRaises():
                    self.lines += ["Exceptions:", ""]
                    self.lines += [
                        f"- `{one.annotation}`: {self.one_line(one.description)}"
                        for one in section.value
                    ]
                    self.lines.append("")
                case _:
                    raise ValueError(f"{path}: a section {section.kind.value} is not supported")

    def one_line(self, text: str) -> str:
        """Converts a description to Markdown in one line."""
        return " ".join(self.markdown(text).split())

    def markdown(self, text: str) -> str:
        """Converts reStructuredText, as far as this package uses it."""
        lines: list[str] = []
        blocks = re.split(r"::\n\n((?:(?: {4}.*)?\n)*(?: {4}.*))", text)
        for index, block in enumerate(blocks):
            if index % 2:
                code = "\n".join(line[4:] for line in block.split("\n"))
                lines.append(f":\n\n```python\n{code.strip()}\n```")
            else:
                block = re.sub(r":[a-z]+:`([^`]+)`", self.link, block)
                lines.append(block.replace("``", "`"))
        return "".join(lines)

    def link(self, role: re.Match[str]) -> str:
        """Returns a link to an item of this page, or its name if it is elsewhere."""
        name = role[1].removeprefix("~").removeprefix("kiln.")
        owner, _, member = name.partition(".")
        if not member and owner not in self.items:
            owner, member = self.owner, name
            name = f"{owner}.{member}"
        item = self.items.get(owner)
        if item is not None and (not member or member in item.members):
            return f"[`{name}`](#{name})"
        return f"`{role[1]}`"


def resolved(item: griffe.Object | griffe.Alias) -> griffe.Object:
    """Returns the item behind an import."""
    if isinstance(item, griffe.Module):
        # Python prefers the imported function `launch` over the module with the same name.
        item = item.members[item.name]
    return item.final_target if isinstance(item, griffe.Alias) else item


def is_public(item: griffe.Object | griffe.Alias) -> bool:
    """Returns whether a member of a class belongs to the API."""
    return not item.name.startswith("_")


def public_methods(one: griffe.Class) -> Iterator[griffe.Function]:
    """Returns the methods of a class that belong to the API."""
    for member in one.members.values():
        if isinstance(member, griffe.Function) and is_public(member):
            yield member


def signature(name: str, function: griffe.Function) -> str:
    """Returns the signature of a function, with a line for each parameter if it is long."""
    parameters: list[str] = []
    is_keyword_only = False
    for one in function.parameters:
        if one.name in ("self", "cls"):
            continue
        if one.kind is griffe.ParameterKind.var_positional:
            is_keyword_only = True
        elif one.kind is griffe.ParameterKind.keyword_only and not is_keyword_only:
            parameters.append("*")
            is_keyword_only = True
        text = {"variadic positional": "*", "variadic keyword": "**"}.get(
            one.kind.value if one.kind else "", ""
        )
        text += one.name
        if one.annotation is not None:
            text += ": " + str(one.annotation).strip("\"'")
        if one.default is not None and not text.startswith("*"):
            text += f" = {one.default}"
        parameters.append(text)
    is_constructor = function.name == "__init__"
    returns = (
        ""
        if function.returns is None or is_constructor
        else " -> " + str(function.returns).strip("\"'")
    )
    line = f"{name}({', '.join(parameters)}){returns}"
    if len(line) <= 100:
        return line
    return f"{name}(\n" + "".join(f"    {one},\n" for one in parameters) + f"){returns}"


if __name__ == "__main__":
    main()
