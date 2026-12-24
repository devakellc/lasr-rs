// Surfaces of lasR's own spikefree (spec ST-16), for
// tests/golden/delaunay/spikefree.txt. Compiled and run by delaunay_cases.py.
//
// Standard input holds sets: a line `S <name> <points> <freeze_distance>
// <height_buffer>`, then a line `P <x> <y> <z> <kept>` for each point, in steps of
// 0.001, with 0 for a point that the filter of the stage leaves out. Each is
// printed again, followed by a line `R <value> ...` for each row of cells of 1 by
// 1 from the north, `-` for a cell without data. The cells cover the box of all
// points, from whole numbers, and are sampled at their centres.
//
// What the stage does with the points, their order in single precision included,
// is that of src/LASRstages/spikefree.cpp.
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <iostream>
#include <numeric>
#include <string>
#include <vector>

#include "spikefree/Spikefree.h"

struct Point {
  double x, y, z;
  int kept;
};

int main() {
  std::string tag, name, distance, buffer;
  size_t count;
  while (std::cin >> tag >> name >> count >> distance >> buffer) {
    std::printf("S %s %zu %s %s\n", name.c_str(), count, distance.c_str(), buffer.c_str());
    std::vector<Point> points;
    Spikefree::Bbox box{1e300, 1e300, 1e300, -1e300, -1e300, 0};
    for (size_t i = 0; i < count; i++) {
      long x, y, z;
      int kept;
      std::cin >> tag >> x >> y >> z >> kept;
      std::printf("P %ld %ld %ld %d\n", x, y, z, kept);
      const Point p{x * 0.001, y * 0.001, z * 0.001, kept};
      points.push_back(p);
      box.xmin = std::min(box.xmin, p.x), box.xmax = std::max(box.xmax, p.x);
      box.ymin = std::min(box.ymin, p.y), box.ymax = std::max(box.ymax, p.y);
      box.zmin = box.zmax = std::min(box.zmin, p.z);
    }
    Spikefree::Parameters parameters;
    parameters.d_f = std::stof(distance);
    parameters.h_b = std::stof(buffer);
    Spikefree::Spikefree surface(parameters, box);
    for (const Point& p : points)
      if (p.kept) surface.pre_insert_point(p.x, p.y, p.z);
    std::vector<size_t> order(count);
    std::iota(order.begin(), order.end(), 0);
    std::sort(order.begin(), order.end(),
              [&](size_t a, size_t b) { return (float)points[a].z > (float)points[b].z; });
    for (size_t i : order)
      if (points[i].kept) surface.insert_point(points[i].x, points[i].y, points[i].z);
    for (double y = std::ceil(box.ymax) - 0.5; y > std::floor(box.ymin); y--) {
      std::printf("R");
      for (double x = std::floor(box.xmin) + 0.5; x < std::ceil(box.xmax); x++) {
        const double z = surface.get_z(x, y);
        if (std::isnan(z))
          std::printf(" -");
        else
          std::printf(" %.6f", z);
      }
      std::printf("\n");
    }
  }
}
