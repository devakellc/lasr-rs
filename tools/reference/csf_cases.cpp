// Runs lasR's cloth simulation, the class CSF of its src/vendor/csf, on clouds
// given to it, as the stage classify_with_csf does with one thread (spec
// ST-18). Linked by csf_cases.py against the lasR.so of the R package in the
// reference image, so that the code that runs is lasR's as it was built.
//
// Reads from standard input, all little-endian, until its end: the number of
// points (i64), slope_smooth, rigidness, iterations (i32), class_threshold,
// cloth_resolution, time_step (f32), and x, y, z of each point (f64).
//
// Writes a line for each: the number of particles, a digest of the bits of their
// heights, upside down as the simulation has them, the number of ground points,
// and a digest of a 1 for each ground point and a 0 for each other. The time of
// each simulation goes to standard error.

#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <vector>

#include "csf/CSF.h"

namespace {

template <typename T> bool read(T *values, size_t n) {
  return fread(values, sizeof(T), n, stdin) == n;
}

// FNV-1a, a word at a time.
struct Digest {
  uint64_t state = 0xcbf29ce484222325;
  void add(uint64_t word) { state = (state ^ word) * 0x100000001b3; }
};

} // namespace

int main() {
  int64_t n;
  while (read(&n, 1)) {
    int32_t whole[3];
    float real[3];
    std::vector<csf::Point> points(n);
    if (!read(whole, 3) || !read(real, 3)) return 1;
    for (csf::Point &p : points)
      if (!read(p.u, 3)) return 1;

    CSF csf;
    csf.params.bSloopSmooth = whole[0];
    csf.params.rigidness = whole[1];
    csf.params.interations = whole[2];
    csf.params.class_threshold = real[0];
    csf.params.cloth_resolution = real[1];
    csf.params.time_step = real[2];
    csf.ncpu = 1;
    csf.setPointCloud(points);

    std::vector<int> ground, others;
    auto start = std::chrono::steady_clock::now();
    csf.do_filtering(ground, others, false);
    std::chrono::duration<double> took = std::chrono::steady_clock::now() - start;
    fprintf(stderr, "%.3f s\n", took.count());

    // x, y and the height, turned back, of each particle.
    std::vector<double> cloth = csf.do_cloth_export();
    Digest heights, classes;
    for (size_t i = 2; i < cloth.size(); i += 3) {
      double height = -cloth[i];
      uint64_t bits;
      memcpy(&bits, &height, 8);
      heights.add(bits);
    }
    size_t next = 0;
    for (int64_t i = 0; i < n; i++) {
      bool is_ground = next < ground.size() && ground[next] == i;
      classes.add(is_ground);
      next += is_ground;
    }
    printf("%zu %016llx %zu %016llx\n", cloth.size() / 3,
           (unsigned long long)heights.state, ground.size(),
           (unsigned long long)classes.state);
  }
  return 0;
}
