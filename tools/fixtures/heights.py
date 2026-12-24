#!/usr/bin/env python3
"""Make tests/data/heights/topography.laz: the first point of each height of
lasR's Topography.las, for `spikefree`, whose order lasR leaves open among equal
heights (ST-16, VF-7).

    tools/reference/run.sh heights           # write it, in the reference image
    tools/reference/run.sh heights --check   # fail if it would change

The 46,779 points keep their order, their x, y and z and their return numbers;
every other field is 0 but for the class, 1. LAS 1.2, format 0, without a CRS.
"""

import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[2]
SOURCE = Path("/data/lasr/Topography.las")
TARGET = ROOT / "tests" / "data" / "heights" / "topography.laz"
RECORD = 20


def cloud(data: bytes) -> bytes:
    def u(at, n):
        return int.from_bytes(data[at:at + n], "little")
    length = u(105, 2)
    points = np.frombuffer(data, np.uint8, offset=u(96, 4))
    points = points[:len(points) // length * length].reshape(-1, length)
    z = points[:, 8:12].copy().view("<i4")[:, 0]
    points = points[np.sort(np.unique(z, return_index=True)[1])]
    n = len(points)
    # The header of LAS 1.2 counts returns 1 to 5.
    returns = np.bincount(points[:, 14] & 7, minlength=8)
    records = np.zeros((n, RECORD), np.uint8)
    records[:, :12] = points[:, :12]
    records[:, 14] = points[:, 14] & 0x3F
    records[:, 15] = 1
    xyz = points[:, :12].copy().view("<i4").astype("<f8")
    xyz = xyz * np.frombuffer(data, "<f8", 3, 131) + np.frombuffer(data, "<f8", 3, 155)
    head = bytearray(227)
    head[:4] = b"LASF"
    head[24:26] = bytes((1, 2))
    head[26:58] = b"lasr-rs".ljust(32, b"\0")
    head[58:90] = b"tools/fixtures/heights.py".ljust(32, b"\0")
    head[90:94] = (1).to_bytes(2, "little") + (2026).to_bytes(2, "little")
    head[94:96] = (227).to_bytes(2, "little")
    head[96:100] = (227).to_bytes(4, "little")
    head[105:107] = RECORD.to_bytes(2, "little")
    head[107:111] = n.to_bytes(4, "little")
    head[111:131] = returns[1:6].astype("<u4").tobytes()
    head[131:179] = data[131:179]
    head[179:227] = np.c_[xyz.max(0), xyz.min(0)].astype("<f8").tobytes()
    return bytes(head) + records.tobytes()


def main() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        las, laz = Path(tmp) / "h.las", Path(tmp) / "h.laz"
        las.write_bytes(cloud(SOURCE.read_bytes()))
        subprocess.run(["laszip", "-i", str(las), "-o", str(laz)], check=True)
        made = laz.read_bytes()
    if "--check" in sys.argv[1:]:
        if not TARGET.exists() or TARGET.read_bytes() != made:
            print(f"{TARGET.relative_to(ROOT)} would change", file=sys.stderr)
            return 1
    else:
        TARGET.parent.mkdir(exist_ok=True)
        TARGET.write_bytes(made)
    print(f"{TARGET.relative_to(ROOT)}: {len(made)} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
