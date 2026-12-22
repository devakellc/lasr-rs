// The intervals of points that LASlib selects with a .lax file, for regions
// read from standard input: what lasR asks of an index (spec IO-48). lax.py
// compiles this against the LASlib and the LASzip that lasR vendors, in the
// reference image.
//
//   lax_intervals <file.las|file.laz> < regions
//
// A region is a line of standard input:
//
//   R <xmin> <ymin> <xmax> <ymax> <count>    a rectangle
//   C <x> <y> <radius> <count>               a circle
//
// The file is opened with the region as lasR opens it (LASio::query), with
// the numbers given: lasR adds its EPSILON before it calls LASlib, so the
// caller adds it here. The answer is a line:
//
//   <points> <n> <first>-<last> ...
//
// the n intervals that LazBlocks::index_intervals takes from the index, in
// its order, both ends included; <points> is the number of points LASlib
// then reads in the region when <count> is 1, else -1. A region that does
// not meet the box of the header is not asked of the index: `outside`. A
// file whose index LASlib does not read answers `none`, and one it fails on
// `error <message>`.

#include <cstdio>
#include <exception>
#include <memory>
#include <string>
#include <utility>
#include <vector>

#include "lasindex.hpp"
#include "lasreader.hpp"
#include "lasreader_las.hpp"

static void answer(const char* file, bool circle, const double* v, bool count) {
  LASreadOpener opener;
  opener.add_file_name(file);
  if (circle)
    opener.set_inside_circle(v[0], v[1], v[2]);
  else
    opener.set_inside_rectangle(v[0], v[1], v[2], v[3]);
  std::unique_ptr<LASreader> reader(opener.open());
  LASreaderLAS* las = dynamic_cast<LASreaderLAS*>(reader.get());
  if (las == nullptr) {
    printf("error cannot open\n");
    return;
  }
  LASindex* lax = las->get_index();
  if (lax == nullptr) {
    printf("none\n");
  } else if (las->is_outside_query()) {
    printf("outside\n");
  } else {
    std::vector<std::pair<U64, U64>> intervals;
    if (lax->get_intervals())
      while (lax->has_intervals()) intervals.emplace_back(lax->start, lax->end);
    long long points = -1;
    if (count) {
      // The walk above moved the index past its intervals: a reader of its
      // own reads the points.
      LASreadOpener again;
      again.add_file_name(file);
      if (circle)
        again.set_inside_circle(v[0], v[1], v[2]);
      else
        again.set_inside_rectangle(v[0], v[1], v[2], v[3]);
      std::unique_ptr<LASreader> points_reader(again.open());
      points = 0;
      while (points_reader->read_point()) points++;
      points_reader->close();
    }
    printf("%lld %zu", points, intervals.size());
    for (const auto& i : intervals) printf(" %llu-%llu", i.first, i.second);
    printf("\n");
  }
  reader->close();
}

int main(int argc, char** argv) {
  if (argc != 2) {
    fprintf(stderr, "lax_intervals <file> < regions\n");
    return 2;
  }
  char kind;
  while (scanf(" %c", &kind) == 1) {
    double v[4] = {0, 0, 0, 0};
    const int n = kind == 'C' ? 3 : 4;
    for (int i = 0; i < n; i++)
      if (scanf("%lf", &v[i]) != 1) return 2;
    int count;
    if (scanf("%d", &count) != 1) return 2;
    try {
      answer(argv[1], kind == 'C', v, count == 1);
    } catch (const std::exception& e) {
      printf("error %s\n", e.what());
    }
  }
  return 0;
}
