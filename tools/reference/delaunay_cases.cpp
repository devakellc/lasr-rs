// Triangulations of lasR's own delaunator (spec AL-1), for
// tests/golden/delaunay/triangles.txt. Compiled and run by delaunay_cases.py.
//
// Standard input holds sets: a line `S <name> <points>`, then a line
// `P <x> <y>` for each point, X and Y in whole steps of the scale. Each is
// printed again, followed by a line `T <a> <b> <c>` for each triangle: the
// numbers of its points, clockwise, the least first, in ascending order.
//
// The numbers go to delaunator as they are, and exactly. The stage
// `triangulate` of lasR moves every coordinate by a random amount of about
// 1e-10 first (LASRtriangulate::process), so that the side drawn between four
// points on one circle differs from run to run; here it is the one that the
// order of the points gives.
#include <algorithm>
#include <array>
#include <cstdio>
#include <iostream>
#include <string>
#include <vector>

#include "delaunator/delaunator.hpp"

int main() {
  std::string tag, name;
  size_t count;
  while (std::cin >> tag >> name >> count) {
    std::vector<double> coords;
    std::printf("S %s %zu\n", name.c_str(), count);
    for (size_t i = 0; i < count; i++) {
      long x, y;
      std::cin >> tag >> x >> y;
      std::printf("P %ld %ld\n", x, y);
      coords.push_back(x);
      coords.push_back(y);
    }
    delaunator::Delaunator d(coords);
    std::vector<std::array<size_t, 3>> triangles;
    for (size_t i = 0; i < d.triangles.size(); i += 3) {
      std::array<size_t, 3> t = {d.triangles[i], d.triangles[i + 1],
                                 d.triangles[i + 2]};
      std::rotate(t.begin(), std::min_element(t.begin(), t.end()), t.end());
      triangles.push_back(t);
    }
    std::sort(triangles.begin(), triangles.end());
    for (const auto& t : triangles)
      std::printf("T %zu %zu %zu\n", t[0], t[1], t[2]);
  }
}
