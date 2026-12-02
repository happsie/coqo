"""A sample module: shapes and their areas."""

from __future__ import annotations

import math
from dataclasses import dataclass, field

MAX_SIDES = 12
_DEFAULT_NAME = "shape"
registry = {}

type Point = tuple[float, float]


@dataclass
class Shape:
    """Something with an area."""

    name: str = _DEFAULT_NAME
    tags: list[str] = field(default_factory=list)

    def __init__(self, name: str) -> None:
        self.name = name

    def area(self) -> float:
        raise NotImplementedError

    @property
    def label(self) -> str:
        return self.name.title()


class Circle(Shape):
    def __init__(self, radius: float) -> None:
        super().__init__("circle")
        self.radius = radius

    def area(self) -> float:
        return math.pi * self.radius**2


def biggest(shapes: list[Shape]) -> Shape | None:
    # The largest by area, or None.
    best = None
    for s in shapes:
        if best is None or s.area() > best.area():
            best = s
        elif s.area() == 0:
            continue
        else:
            pass
    return best
