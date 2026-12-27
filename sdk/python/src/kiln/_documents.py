"""Conversion of the models to and from JSON."""

import dataclasses
import json
import types
import typing
from datetime import datetime
from enum import Enum
from functools import cache
from typing import Any, TypeVar

from .errors import InvalidResponseError

T = TypeVar("T")


def to_json(document: Any) -> bytes:
    """Returns the JSON representation of a document."""
    return json.dumps(to_plain(document), separators=(",", ":")).encode()


def to_plain(value: Any) -> Any:
    """Converts models to dictionaries.

    Fields with their default value are omitted, so that Kiln uses its own default.
    """
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {
            field.name: to_plain(getattr(value, field.name))
            for field in dataclasses.fields(value)
            if not _is_default(field, getattr(value, field.name))
        }
    if isinstance(value, dict):
        return {str(key): to_plain(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [to_plain(item) for item in value]
    return value


def _is_default(field: "dataclasses.Field[Any]", value: Any) -> bool:
    if field.default_factory is not dataclasses.MISSING:
        return bool(value == field.default_factory())
    return field.default is not dataclasses.MISSING and value == field.default


def from_json(kind: type[T], text: bytes | str) -> T:
    """Parses a document of Kiln. Unknown fields of newer versions are ignored."""
    try:
        return typing.cast(T, from_plain(kind, json.loads(text)))
    except (ValueError, RecursionError) as error:
        raise InvalidResponseError(f"invalid response: {error}") from error


def from_plain(kind: Any, value: Any) -> Any:
    """Converts a value to the given type.

    The process of a VM may be compromised by its guest, so all types are verified. Raises
    ValueError.
    """
    if kind is Any:
        return value
    origin = typing.get_origin(kind)
    if origin in (types.UnionType, typing.Union):
        (inner,) = (one for one in typing.get_args(kind) if one is not types.NoneType)
        return None if value is None else from_plain(inner, value)
    if origin is list:
        (inner,) = typing.get_args(kind)
        return [from_plain(inner, item) for item in _expect(list, value)]
    if origin is dict:
        key, inner = typing.get_args(kind)
        return {key(name): from_plain(inner, item) for name, item in _expect(dict, value).items()}
    if dataclasses.is_dataclass(kind):
        return _model(typing.cast(type, kind), _expect(dict, value))
    if kind is datetime:
        return datetime.fromisoformat(_expect(str, value))
    if issubclass(kind, Enum):
        return kind(_expect(str, value))
    return _expect(kind, value)


def _model(kind: type, document: dict[str, Any]) -> Any:
    values = {}
    for name, field_type in _field_types(kind).items():
        if name in document:
            values[name] = from_plain(field_type, document[name])
    try:
        return kind(**values)
    except TypeError as error:
        raise ValueError(f"a field is missing: {error}") from error


@cache
def _field_types(kind: type) -> dict[str, Any]:
    return typing.get_type_hints(kind)


def _expect(kind: type, value: Any) -> Any:
    # In Python, True is an integer.
    if not isinstance(value, kind) or (kind is int and isinstance(value, bool)):
        raise ValueError(f"{value!r:.80} is not of type {kind.__name__}")
    return value
