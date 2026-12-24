// Triangulations of lasR's own incremental code with frozen triangles (spec
// AL-6), for tests/golden/delaunay/frozen.txt. Compiled and run by
// delaunay_cases.py.
//
// Standard input holds sets: a line `S <name> <points> <side> <drop>`, then a
// line `P <x> <y> <z>` for each point, in whole steps of the scale and in the
// order in which they are inserted. Each is printed again, followed by a line
// `T <a> <b> <c> <frozen>` for each triangle without a corner of the outer
// square: the numbers of its points, clockwise, the least first, in ascending
// order, and 1 when it is frozen.
//
// The rule is that of lasR's Spikefree::insert_point: a point in a triangle
// whose sides are no longer than <side> and whose corners all lie <drop> or more
// above it freezes the triangle, and is left out. A point in a frozen triangle
// is left out too. The numbers go in as they are, less the middle of the box, as
// lasR has it; as whole numbers they are exact.
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdio>
#include <iostream>
#include <string>
#include <vector>

#include "hporro/delaunay.h"

using namespace IncrementalDelaunay;

int main() {
  std::string tag, name;
  size_t count;
  double side, drop;
  while (std::cin >> tag >> name >> count >> side >> drop) {
    std::printf("S %s %zu %.0f %.0f\n", name.c_str(), count, side, drop);
    std::vector<Vec2> points;
    double lo[2] = {1e300, 1e300}, hi[2] = {-1e300, -1e300};
    for (size_t i = 0; i < count; i++) {
      long x, y, z;
      std::cin >> tag >> x >> y >> z;
      std::printf("P %ld %ld %ld\n", x, y, z);
      points.emplace_back(x, y, z);
      points.back().fid = i;
      lo[0] = std::min(lo[0], (double)x), hi[0] = std::max(hi[0], (double)x);
      lo[1] = std::min(lo[1], (double)y), hi[1] = std::max(hi[1], (double)y);
    }
    const double middle[2] = {std::round((lo[0] + hi[0]) / 2), std::round((lo[1] + hi[1]) / 2)};
    Grid grid(lo[0] - middle[0], lo[1] - middle[1], hi[0] - middle[0], hi[1] - middle[1],
              std::max(hi[0] - lo[0], hi[1] - lo[1]) / 50);
    Triangulation d(grid);
    for (Vec2 p : points) {
      p.x -= middle[0];
      p.y -= middle[1];
      const int t = d.findContainerTriangleFast(p);
      if (t < 0 || d.is_frozen(t)) continue;
      double longest = 0, lowest = 1e300;
      for (int k = 0; k < 3; k++) {
        const Vec2 a = d.vertices[d.triangles[t].v[k]].pos;
        const Vec2 b = d.vertices[d.triangles[t].v[(k + 1) % 3]].pos;
        longest = std::max(longest, (a - b).dot(a - b));
        lowest = std::min(lowest, a.z);
      }
      if (longest <= side * side && lowest - p.z >= drop)
        d.set_frozen(t, true);
      else
        d.delaunayInsertion(p, t);
    }
    std::vector<std::array<unsigned, 4>> triangles;
    for (int t = 0; t < d.tcount; t++) {
      // Counterclockwise in lasR.
      const int* v = d.triangles[t].v;
      if (v[0] < 4 || v[1] < 4 || v[2] < 4) continue;
      std::array<unsigned, 4> out;
      for (int k = 0; k < 3; k++) out[k] = d.vertices[v[2 - k]].pos.fid;
      std::rotate(out.begin(), std::min_element(out.begin(), out.begin() + 3), out.begin() + 3);
      out[3] = d.is_frozen(t);
      triangles.push_back(out);
    }
    std::sort(triangles.begin(), triangles.end());
    for (const auto& t : triangles) std::printf("T %u %u %u %u\n", t[0], t[1], t[2], t[3]);
  }
}
