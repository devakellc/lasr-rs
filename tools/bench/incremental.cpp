// Times lasR's incremental triangulation, beside
// crates/lasrust-algo/examples/incremental.rs, whose head describes the files:
//
//   V=LASR/src/vendor
//   g++ -O2 -std=c++17 -I $V incremental.cpp $V/hporro/{delaunay,index,pred3d}.cpp -o incremental
//   incremental insert|spikefree IN [OUT]
//
// Coordinates are taken from the middle of the box, and points inserted, as
// lasR's PTD.cpp and Spikefree.cpp do, but in one order for equal heights.
#include <algorithm>
#include <array>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <numeric>
#include <set>
#include <string>
#include <vector>

#include "hporro/delaunay.h"

using namespace IncrementalDelaunay;

static double peak_mb() {
  std::ifstream f("/proc/self/status");
  for (std::string l; std::getline(f, l);)
    if (l.rfind("VmHWM", 0) == 0) return atol(l.c_str() + 6) / 1024.0;
  return 0;
}

int main(int argc, char** argv) {
  if (argc < 3) return 2;
  const bool freezes = std::string(argv[1]) == "spikefree";
  std::ifstream f(argv[2], std::ios::binary | std::ios::ate);
  std::vector<std::array<int32_t, 3>> points(f.tellg() / 12);
  f.seekg(0);
  f.read((char*)points.data(), points.size() * 12);
  std::vector<uint32_t> order(points.size());
  std::iota(order.begin(), order.end(), 0);
  std::stable_sort(order.begin(), order.end(), [&](uint32_t a, uint32_t b) {
    return freezes ? points[a][2] > points[b][2] : points[a][2] < points[b][2];
  });
  std::set<std::pair<int, int>> seen;
  const auto rest = std::stable_partition(order.begin(), order.end(), [&](uint32_t p) {
    return seen.insert({(int)std::floor(points[p][0] / 1000.0), (int)std::floor(points[p][1] / 1000.0)}).second;
  });
  const size_t first = rest - order.begin();
  double lo[2] = {1e300, 1e300}, hi[2] = {-1e300, -1e300}, middle[2];
  for (auto& p : points)
    for (int k = 0; k < 2; k++) lo[k] = std::min(lo[k], p[k] * 0.01), hi[k] = std::max(hi[k], p[k] * 0.01);
  for (int k = 0; k < 2; k++) middle[k] = std::round((lo[k] + hi[k]) / 2);

  const double before = peak_mb();
  const auto start = std::chrono::steady_clock::now();
  Grid grid(lo[0] - middle[0], lo[1] - middle[1], hi[0] - middle[0], hi[1] - middle[1], 1);
  Triangulation d(grid);
  int frozen = 0;
  size_t done = 0;
  d.desactivate_spatial_index();
  for (uint32_t i : order) {
    if (done++ == first) d.activate_spatial_index();
    Vec2 p(points[i][0] * 0.01 - middle[0], points[i][1] * 0.01 - middle[1], points[i][2] * 0.01);
    p.fid = i;
    const int t = d.findContainerTriangleFast(p);
    if (freezes) {
      if (t < 0 || d.is_frozen(t)) continue;
      const int* v = d.triangles[t].v;
      double longest = 0;
      bool above = true;
      for (int k = 0; k < 3; k++) {
        const Vec2 a = d.vertices[v[k]].pos, b = d.vertices[v[(k + 1) % 3]].pos;
        longest = std::max(longest, (a - b).dot(a - b));
        above = above && v[k] > 3 && points[d.vertices[v[k]].pos.fid][2] - points[i][2] >= 50;
      }
      if (above && longest <= 4.0) {
        d.set_frozen(t, true);
        frozen++;
        continue;
      }
    }
    d.delaunayInsertion(p, t);
  }
  const double s = std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
  printf("vertices %d frozen %d seconds %.3f peak_mb %.0f\n", d.vcount - 4, frozen, s, peak_mb() - before);
  if (argc > 3) {
    std::vector<std::array<uint32_t, 3>> out;
    for (int t = 0; t < d.tcount; t++) {
      const int* v = d.triangles[t].v;
      if (v[0] < 4 || v[1] < 4 || v[2] < 4) continue;
      std::array<uint32_t, 3> a;
      for (int k = 0; k < 3; k++) a[k] = d.vertices[v[k]].pos.fid;
      std::sort(a.begin(), a.end());
      out.push_back(a);
    }
    std::sort(out.begin(), out.end());
    std::ofstream(argv[3], std::ios::binary).write((char*)out.data(), out.size() * 12);
  }
}
