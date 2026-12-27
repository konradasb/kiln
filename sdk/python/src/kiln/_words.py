"""Enumerations of the API that newer versions of Kiln can extend."""

from enum import StrEnum
from typing import Self


class Word(StrEnum):
    """An extensible enumeration whose values are equal to their text.

    A value that this version of the package does not know is a member with the text as its value.
    """

    @classmethod
    def _missing_(cls, value: object) -> Self | None:
        if not isinstance(value, str):
            return None
        word = str.__new__(cls, value)
        word._name_ = value
        word._value_ = value
        return word
