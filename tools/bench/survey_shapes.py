"""Points in the shapes of surveys, for the example `delaunay` of lasrust-algo.

    survey_shapes.py SHAPE N OUT [--ordered]

OUT has pairs of i32, X and Y in steps of a centimetre, little-endian: N points at
random in a shape 5 km long that lies at 33 degrees to the axes, the same in every run.
With --ordered they come in the order of flight, along the shape.
"""

import array
import math
import random
import sys

LENGTH = 5000.0
ANGLE = math.radians(33)
random_ = random.Random(5)
u, gauss = random_.random, random_.gauss


def corridor(width, wave=0):
    """A strip, which winds by `wave` to both sides."""
    t = u() * LENGTH
    return t, (u() - 0.5) * width + wave * math.sin(t / LENGTH * 2 * math.pi)


def zigzag(width):
    """A strip with corners, as a power line with its towers."""
    corners = [(0, 0), (1200, 150), (2100, 900), (3300, 700), (4100, 1900), (5000, 1800)]
    i, s = int(u() * 5), u()
    (x0, y0), (x1, y1) = corners[i], corners[i + 1]
    across, length = (u() - 0.5) * width, math.hypot(x1 - x0, y1 - y0)
    return (
        x0 + s * (x1 - x0) - across * (y1 - y0) / length,
        y0 + s * (y1 - y0) + across * (x1 - x0) / length,
    )


def flights(width, gap):
    """Two flight lines."""
    return u() * LENGTH, (u() - 0.5) * width + (u() < 0.5) * (width + gap)


def wires(count, apart):
    """Thin lines, with two centimetres of noise."""
    t = u() * LENGTH
    return t, int(u() * count) * apart + gauss(0, 0.02)


SHAPES = {
    "corridor30": lambda: corridor(30),
    "winding30": lambda: corridor(30, 400),
    "zigzag40": lambda: zigzag(40),
    "flights200gap800": lambda: flights(200, 800),
    "flights200gap3000": lambda: flights(200, 3000),
    "road_edges8": lambda: wires(2, 8.0),
    "wires3x6": lambda: wires(3, 6.0),
    "wires2x800": lambda: wires(2, 800.0),
}


def main():
    name, count, out = sys.argv[1], int(sys.argv[2]), sys.argv[3]
    shape = SHAPES[name]
    cos, sin = math.cos(ANGLE), math.sin(ANGLE)
    points = []
    for _ in range(count):
        x, y = shape()
        points.append((round((x * cos - y * sin) * 100), round((x * sin + y * cos) * 100)))
    if "--ordered" in sys.argv[4:]:
        points.sort(key=lambda p: p[0] * cos + p[1] * sin)
    values = array.array("i", (v for point in points for v in point))
    if sys.byteorder == "big":
        values.byteswap()
    with open(out, "wb") as file:
        values.tofile(file)


main()
