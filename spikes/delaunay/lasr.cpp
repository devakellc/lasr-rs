// P3-0: lasR's own triangulation, timed, for spikes/src/bin/triangulate.rs.
//
//   lasr IN [--noise SEED] [--out TRIANGLES]
//
// Compiled by spikes/delaunay/build.sh with lasR's delaunator and predicates,
// once as they are and once with the test of the circle that lasR had before
// its pull request 316. IN holds pairs of f64. --noise adds what
// LASRtriangulate::process adds, with a fixed seed instead of random_device.
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <random>
#include <string>
#include "delaunator/delaunator.hpp"

static long peak_kb() {
  std::ifstream f("/proc/self/status");
  for (std::string l; std::getline(f, l);)
    if (l.rfind("VmHWM", 0) == 0) return atol(l.c_str() + 6);
  return 0;
}

int main(int argc, char** argv) {
  std::string in = argv[1], out;
  long seed = -1;
  for (int i = 2; i + 1 < argc; i += 2) {
    if (std::string(argv[i]) == "--noise") seed = atol(argv[i + 1]);
    if (std::string(argv[i]) == "--out") out = argv[i + 1];
  }
  std::ifstream f(in, std::ios::binary | std::ios::ate);
  std::vector<double> c(f.tellg() / 8);
  f.seekg(0);
  f.read((char*)c.data(), c.size() * 8);
  if (seed >= 0) {
    std::default_random_engine gen(seed);
    std::normal_distribution<double> noise(0.0, 1e-10);
    for (double& v : c) v += noise(gen);
  }
  long before = peak_kb();
  auto t0 = std::chrono::steady_clock::now();
  try {
    delaunator::Delaunator d(c);
    double s = std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count();
    printf("triangles %zu seconds %.3f peak_mb %.0f\n", d.triangles.size() / 3, s, (peak_kb() - before) / 1024.0);
    if (!out.empty()) {
      std::ofstream o(out, std::ios::binary);
      for (size_t t : d.triangles) { uint32_t v = t; o.write((char*)&v, 4); }
    }
  } catch (const std::exception& e) {
    printf("error %s\n", e.what());
    return 1;
  }
}
