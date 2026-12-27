// The classes of lasR's own classify_with_ptd (spec AL-10), for
// tests/golden/delaunay/ptd.txt. Compiled and run by delaunay_cases.py, without
// OpenMP: on one thread.
//
// Standard input holds sets: a line `S <name> <points> <scale> <distance>
// <angle> <res> <spacing> <max_iter>`, then a line `P <x> <y> <z>` for each
// point, in whole steps of the scale. Each is printed again, the points with
// their class: 2 for ground, 7 for an outlier, 1 for the rest.
//
// Before the sets it prints what the C++ library does that lasrust_algo::ptd writes
// anew (D257, D286): a line `R <seed> <count>` with 20 numbers of
// uniform_real_distribution, as the bits of the f64, and 20 of
// uniform_int_distribution below <count>, one after the other from one mt19937;
// and lines `K <key>...`, each followed by a line `O <place>...`, the places of the
// keys after std::sort by key alone. The last keys were chosen while they were
// sorted (M. D. McIlroy, A killer adversary for quicksort, 1999), so that the
// sort changes to a heap.
//
// With the arguments `IN DISTANCE ANGLE RES SPACING OUT` it reads and writes what
// crates/lasrust-algo/examples/ptd.rs does, and prints the time.
//
// What LASRptd::process does around it is repeated here: the box is that of the
// points.
#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iostream>
#include <numeric>
#include <random>
#include <string>
#include <vector>

#include "ptd/PTD.h"

struct Cloud {
  double scale[3], offset[3];
  std::vector<int32_t> xyz;
  double at(size_t i, int k) const { return xyz[3 * i + k] * scale[k] + offset[k]; }
};

static std::vector<char> classes(const Cloud& cloud, const PTD::Parameters& parameters) {
  const size_t count = cloud.xyz.size() / 3;
  double lo[3] = {1e300, 1e300, 1e300}, hi[3] = {-1e300, -1e300, -1e300};
  for (size_t i = 0; i < count; i++)
    for (int k = 0; k < 3; k++) {
      lo[k] = std::min(lo[k], cloud.at(i, k));
      hi[k] = std::max(hi[k], cloud.at(i, k));
    }
  PTD::PTD ptd(parameters, {lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]});
  for (size_t i = 0; i < count; i++) ptd.insert_point(cloud.at(i, 0), cloud.at(i, 1), cloud.at(i, 2), i);
  ptd.run();
  std::vector<char> out(count, 1);
  for (unsigned i : ptd.get_ground_fid()) out[i] = 2;
  for (unsigned i : ptd.get_spikes_fid()) out[i] = 7;
  return out;
}

static void library() {
  for (unsigned seed : {42u, 4u, 4000000000u})
    for (int count : {3, 12, 2000000000}) {
      std::mt19937 generator(seed);
      std::uniform_real_distribution<double> half(-0.5, 0.5);
      std::uniform_int_distribution<int> below(0, count - 1);
      std::printf("R %u %d", seed, count);
      for (int i = 0; i < 20; i++) {
        const double value = half(generator);
        uint64_t bits;
        std::memcpy(&bits, &value, 8);
        std::printf(" %016lx", bits);
      }
      for (int i = 0; i < 20; i++) std::printf(" %d", below(generator));
      std::printf("\n");
    }
  std::vector<std::vector<int>> all;
  for (auto [n, m] : {std::pair{1, 1}, {2, 1}, {16, 3}, {17, 1}, {17, 4}, {100, 7}, {600, 1}, {600, 40}, {600, 100000}}) {
    all.emplace_back();
    for (long i = 0; i < n; i++) all.back().push_back((i * i * 7919 + i * 31) % m);
  }
  const int n = 600, gas = n;
  std::vector<int> keys(n, gas), places(n);
  std::iota(places.begin(), places.end(), 0);
  int solid = 0, candidate = 0;
  std::sort(places.begin(), places.end(), [&](int x, int y) {
    if (keys[x] == gas && keys[y] == gas) keys[x == candidate ? x : y] = solid++;
    if (keys[x] == gas) candidate = x;
    else if (keys[y] == gas) candidate = y;
    return keys[x] < keys[y];
  });
  all.push_back(keys);
  // The same with ties among the keys that were chosen last, which the heap gets.
  for (int& key : keys)
    if (key > 200) key = 200 + (key - 200) / 4;
  all.push_back(keys);
  for (const auto& keys : all) {
    std::vector<std::pair<int, int>> sorted;
    for (size_t i = 0; i < keys.size(); i++) sorted.emplace_back(keys[i], i);
    std::sort(sorted.begin(), sorted.end(), [](const auto& a, const auto& b) { return a.first < b.first; });
    std::printf("K");
    for (int key : keys) std::printf(" %d", key);
    std::printf("\nO");
    for (const auto& [key, place] : sorted) std::printf(" %d", place);
    std::printf("\n");
  }
}

int main(int argc, char** argv) {
  PTD::Parameters parameters;
  Cloud cloud;
  if (argc == 7) {
    std::ifstream in(argv[1], std::ios::binary);
    in.read((char*)cloud.scale, 24);
    in.read((char*)cloud.offset, 24);
    int32_t point[3];
    while (in.read((char*)point, 12)) cloud.xyz.insert(cloud.xyz.end(), point, point + 3);
    parameters.max_iteration_distance = std::atof(argv[2]);
    parameters.max_iteration_angle = std::atof(argv[3]);
    parameters.seed_resolution_search = std::atof(argv[4]);
    parameters.spacing = std::atof(argv[5]);
    const auto start = std::chrono::steady_clock::now();
    const std::vector<char> out = classes(cloud, parameters);
    const std::chrono::duration<double> took = std::chrono::steady_clock::now() - start;
    std::printf("%zu points: %zu ground, %zu outliers in %.3f s\n", out.size(),
                (size_t)std::count(out.begin(), out.end(), 2),
                (size_t)std::count(out.begin(), out.end(), 7), took.count());
    std::ofstream(argv[6], std::ios::binary).write(out.data(), out.size());
    return 0;
  }
  library();
  std::string tag, name, scale, distance, angle, res, spacing;
  size_t count;
  while (std::cin >> tag >> name >> count >> scale >> distance >> angle >> res >> spacing >>
         parameters.max_iter) {
    std::printf("S %s %zu %s %s %s %s %s %u\n", name.c_str(), count, scale.c_str(),
                distance.c_str(), angle.c_str(), res.c_str(), spacing.c_str(), parameters.max_iter);
    parameters.max_iteration_distance = std::stof(distance);
    parameters.max_iteration_angle = std::stof(angle);
    parameters.seed_resolution_search = std::stof(res);
    parameters.spacing = std::stof(spacing);
    for (int k = 0; k < 3; k++) cloud.scale[k] = std::stod(scale), cloud.offset[k] = 0;
    cloud.xyz.resize(3 * count);
    for (size_t i = 0; i < count; i++) std::cin >> tag >> cloud.xyz[3 * i] >> cloud.xyz[3 * i + 1] >> cloud.xyz[3 * i + 2];
    const std::vector<char> out = classes(cloud, parameters);
    for (size_t i = 0; i < count; i++)
      std::printf("P %d %d %d %d\n", cloud.xyz[3 * i], cloud.xyz[3 * i + 1], cloud.xyz[3 * i + 2], out[i]);
  }
}
