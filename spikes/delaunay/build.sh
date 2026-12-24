#!/bin/sh
# Compiles lasR's triangulation for the comparison of P3-0:
#   spikes/delaunay/build.sh LASR_SOURCE OUT_DIRECTORY
# makes OUT/lasr, as lasR has it, and OUT/lasr-naive, with the test of the
# circle of lasR before its pull request 316.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
v=$1/src/vendor
out=$2
mkdir -p "$out/naive/delaunator"
g++ -O2 -std=c++17 -I "$v" "$here/lasr.cpp" "$v/delaunator/delaunator.cpp" "$v/hporro/pred3d.cpp" -o "$out/lasr"
cp "$v/delaunator/delaunator.hpp" "$out/naive/delaunator/"
python3 - "$v/delaunator/delaunator.cpp" "$out/naive/delaunator/delaunator.cpp" <<'PY'
import sys
text = open(sys.argv[1]).read()
old = "return incircle(pa, pb, pc, pd) < 0.0;"
assert text.count(old) == 1
new = """const double dx = ax - px, dy = ay - py, ex = bx - px, ey = by - py, fx = cx - px, fy = cy - py;
  const double ap = dx * dx + dy * dy, bp = ex * ex + ey * ey, cp = fx * fx + fy * fy;
  return (dx * (ey * cp - bp * fy) - dy * (ex * cp - bp * fx) + ap * (ex * fy - ey * fx)) < 0.0;"""
open(sys.argv[2], "w").write(text.replace(old, new))
PY
g++ -O2 -std=c++17 -I "$out/naive" -I "$v" "$here/lasr.cpp" "$out/naive/delaunator/delaunator.cpp" "$v/hporro/pred3d.cpp" -o "$out/lasr-naive"
