// The searches of crates/lasrust-algo/examples/index_speed.rs with nanoflann as
// lasR uses it (PointCloud.h, PointCloud::knn), for docs/benchmarks.md, section
// P3a-1. The points are read from a file of X, Y and Z as int32 in steps of
// 0.01, into records of 40 bytes from which each coordinate is converted when it
// is asked for, as lasR's PointCloudAdaptor does.
//
//   g++ -O2 -std=c++17 -fopenmp -I <lasR>/src/vendor \
//       tools/bench/index_nanoflann.cpp -o index_nanoflann
//   ./index_nanoflann <file> <threads>

#include "nanoflann/nanoflann.h"

#include <sys/resource.h>

#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

struct Cloud {
  static constexpr size_t RECORD = 40;
  std::vector<char> records;
  size_t kdtree_get_point_count() const { return records.size() / RECORD; }
  double kdtree_get_pt(size_t point, int axis) const {
    int32_t stored;
    std::memcpy(&stored, &records[point * RECORD + 4 * axis], 4);
    return 0.0 + 0.01 * stored;
  }
  template <class Box> bool kdtree_get_bbox(Box&) const { return false; }
};

using KDTree = nanoflann::KDTreeSingleIndexAdaptor<
    nanoflann::L2_Simple_Adaptor<double, Cloud>, Cloud, 3>;

double now() {
  const auto time = std::chrono::steady_clock::now().time_since_epoch();
  return std::chrono::duration<double>(time).count();
}

double peak() {
  rusage usage;
  getrusage(RUSAGE_SELF, &usage);
  return usage.ru_maxrss * 1024.0;
}

int main(int argc, char** argv) {
  if (argc != 3) return 2;
  const int threads = std::atoi(argv[2]);
  Cloud cloud;
  std::FILE* file = std::fopen(argv[1], "rb");
  if (!file) return 1;
  std::fseek(file, 0, SEEK_END);
  const size_t n = std::ftell(file) / 12;
  std::rewind(file);
  cloud.records.resize(n * Cloud::RECORD);
  for (size_t i = 0; i < n; i++)
    if (std::fread(&cloud.records[i * Cloud::RECORD], 12, 1, file) != 1) return 1;

  std::printf("%zu points, %d threads; seconds\n", n, threads);
  const double before = peak();
  double start = now();
  KDTree tree(3, cloud, nanoflann::KDTreeSingleIndexAdaptorParams(10));
  std::printf("tree, built (one thread) %.3f, %.1f bytes a point\n", now() - start,
              (peak() - before) / n);

  auto place = [&](size_t i, double* at) {
    for (int axis = 0; axis < 3; axis++) at[axis] = cloud.kdtree_get_pt(i, axis);
  };
  start = now();
  double sum = 0;
#pragma omp parallel for num_threads(threads) reduction(+ : sum)
  for (size_t i = 0; i < n; i++) {
    double at[3];
    place(i, at);
    std::vector<KDTree::IndexType> points(11);
    std::vector<double> distances(11);
    const size_t found = tree.knnSearch(at, 11, points.data(), distances.data());
    sum += std::sqrt(distances[found - 1]);
  }
  std::printf("10 nearest of each point %.3f (sum %.6f)\n", now() - start, sum);
  start = now();
  size_t inside = 0;
#pragma omp parallel for num_threads(threads) reduction(+ : inside)
  for (size_t i = 0; i < n; i++) {
    double at[3];
    place(i, at);
    std::vector<nanoflann::ResultItem<KDTree::IndexType, double>> matches;
    inside += tree.radiusSearch(at, 1.0, matches);
  }
  std::printf("all within 1 m of each %.3f (%zu)\n", now() - start, inside);
}
