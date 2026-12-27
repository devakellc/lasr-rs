// Neighbours and points of shapes as lasR finds them (spec SX-1 to SX-5): this
// program is compiled against lasR's own nanoflann, GridPartition and Shape in
// the reference image by index_cases.py, with the compiler and flags R built
// lasR with, and prints the table that tests/golden/index/queries.txt holds.
// lasrust-algo reads that table in a tier 1 test
// (crates/lasrust-algo/tests/index_golden.rs).
//
// The searches are those of PointCloud.cpp (knn, query_sphere, rknn, query),
// without its records: the points are those of an uncompressed LAS file, each
// coordinate being offset + scale * stored in double, as Point::get_x gives it.
//
// Lines, each a kind, its arguments and the numbers of the points found:
//
//   F <path>                            the file that the next lines are about
//   K <point> <k> : <points>            PointCloud::knn, the nearest first
//   S <point> <r> : <points>            PointCloud::query_sphere
//   Q <point> <k> <r> : <points>        PointCloud::rknn, the nearest first
//   C <point> <r> : <points>            PointCloud::query with a Circle
//   R <xmin> <ymin> <xmax> <ymax> : <points>       with a Rectangle
//   T <point> <point> <point> : <points>           with a TriangleXYZ
//
// The points of S, C, R and T are in increasing order here, whatever order
// lasR gives them. <r> is what lasR is given: S and Q hand it to nanoflann as
// it is, where it is the square of a radius (spec V305).

#include "Grid.h"
#include "GridPartition.h"
#include "Shape.h"
#include "nanoflann/nanoflann.h"

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

namespace {

struct Cloud {
  std::vector<double> xyz;
  size_t size() const { return xyz.size() / 3; }
  double at(size_t point, int axis) const { return xyz[3 * point + axis]; }
  size_t kdtree_get_point_count() const { return size(); }
  double kdtree_get_pt(size_t point, int axis) const { return at(point, axis); }
  template <class Box> bool kdtree_get_bbox(Box&) const { return false; }
};

// The types and the parameters of PointCloud.h and PointCloud::build_kdtree.
using KDTree = nanoflann::KDTreeSingleIndexAdaptor<
    nanoflann::L2_Simple_Adaptor<double, Cloud>, Cloud, 3>;
using Matches =
    std::vector<nanoflann::ResultItem<KDTree::IndexType, KDTree::DistanceType>>;

template <class T> T field(const std::vector<char>& bytes, size_t at) {
  T value;
  std::memcpy(&value, bytes.data() + at, sizeof value);
  return value;
}

Cloud read(const std::string& path) {
  std::ifstream file(path, std::ios::binary);
  std::vector<char> bytes((std::istreambuf_iterator<char>(file)), {});
  Cloud cloud;
  if (bytes.size() < 227) return cloud;
  const auto start = field<uint32_t>(bytes, 96);
  const auto length = field<uint16_t>(bytes, 105);
  const auto count = field<uint32_t>(bytes, 107);
  for (uint32_t i = 0; i < count; i++)
    for (int axis = 0; axis < 3; axis++) {
      const auto stored =
          field<int32_t>(bytes, start + size_t(i) * length + 4 * axis);
      cloud.xyz.push_back(field<double>(bytes, 155 + 8 * axis) +
                          field<double>(bytes, 131 + 8 * axis) * stored);
    }
  return cloud;
}

void print(const std::vector<size_t>& points) {
  std::printf(" :");
  for (size_t point : points) std::printf(" %zu", point);
  std::printf("\n");
}

void print_sorted(std::vector<size_t> points) {
  std::sort(points.begin(), points.end());
  print(points);
}

void cases(const std::string& root, const std::string& path) {
  const Cloud cloud = read(root + "/" + path);
  std::printf("F %s\n", path.c_str());
  const size_t n = cloud.size();
  KDTree tree(3, cloud, nanoflann::KDTreeSingleIndexAdaptorParams(10));

  double min[2], max[2];
  for (int axis = 0; axis < 2; axis++) {
    min[axis] = max[axis] = cloud.at(0, axis);
    for (size_t i = 0; i < n; i++) {
      min[axis] = std::min(min[axis], cloud.at(i, axis));
      max[axis] = std::max(max[axis], cloud.at(i, axis));
    }
  }
  const double density = n / ((max[0] - min[0]) * (max[1] - min[1]));
  GridPartition partition(min[0], min[1], max[0], max[1],
                          GridPartition::guess_resolution_from_density(density));
  for (size_t i = 0; i < n; i++) partition.insert(cloud.at(i, 0), cloud.at(i, 1));
  auto inside = [&](const Shape& shape) {
    std::vector<Interval> intervals;
    partition.query(shape.xmin(), shape.ymin(), shape.xmax(), shape.ymax(),
                    intervals);
    std::vector<size_t> found;
    for (const auto& interval : intervals)
      for (int i = interval.start; i <= interval.end; i++)
        if (shape.contains(cloud.at(i, 0), cloud.at(i, 1))) found.push_back(i);
    return found;
  };

  for (size_t i = 0; i < n; i += 7) {
    const double at[3] = {cloud.at(i, 0), cloud.at(i, 1), cloud.at(i, 2)};
    for (size_t k : {1, 9}) {
      std::vector<KDTree::IndexType> points(k);
      std::vector<double> distances(k);
      points.resize(tree.knnSearch(at, k, points.data(), distances.data()));
      std::printf("K %zu %zu", i, k);
      print({points.begin(), points.end()});
    }
    for (double r : {1.0, 6.0, 25.0}) {
      Matches matches;
      tree.radiusSearch(at, r, matches);
      std::vector<size_t> points;
      for (const auto& match : matches) points.push_back(match.first);
      std::printf("S %zu %.17g", i, r);
      print_sorted(points);
      std::sort(matches.begin(), matches.end(),
                [](const auto& a, const auto& b) { return a.second < b.second; });
      points.clear();
      for (const auto& match : matches)
        if (points.size() < 4) points.push_back(match.first);
      std::printf("Q %zu 4 %.17g", i, r);
      print(points);
    }
    for (double r : {0.7, 3.0, 11.0}) {
      std::printf("C %zu %.17g", i, r);
      print_sorted(inside(Circle(at[0], at[1], r)));
    }
    // Two corners are points, whose coordinates are the edges.
    const size_t j = (i * 5 + 3) % n, l = (i * 11 + 17) % n;
    const double other[2] = {cloud.at(j, 0), cloud.at(j, 1)};
    const Rectangle box(std::min(at[0], other[0]), std::min(at[1], other[1]),
                        std::max(at[0], other[0]), std::max(at[1], other[1]));
    std::printf("R %.17g %.17g %.17g %.17g", box.minx, box.miny, box.maxx, box.maxy);
    print_sorted(inside(box));
    const TriangleXYZ triangle(PointXYZ(at[0], at[1]), PointXYZ(other[0], other[1]),
                               PointXYZ(cloud.at(l, 0), cloud.at(l, 1)));
    std::printf("T %zu %zu %zu", i, j, l);
    print_sorted(inside(triangle));
  }
}

}  // namespace

int main(int argc, char** argv) {
  std::printf("# Written by tools/reference/index_cases.py, do not edit. The format is\n"
              "# in tools/reference/index_cases.cpp.\n");
  for (int i = 2; i < argc; i++) cases(argv[1], argv[i]);
  return 0;
}
