// Grows crowns with lasR's own region_growing (spec FX-33): the method
// LASRregiongrowing::process, on heights and seeds that are given to it. Linked by
// crown_cases.py against the lasR.so of the R package in the reference image, so that
// the code that runs is lasR's as it was built, not a copy.
//
// Reads from standard input, all little-endian: ncols, nrows (i32), the west and the
// north edge and the size of the cells (f64), the heights (f32, no data -9999), the
// number of cases (i32), and for each case th_tree, th_seed, th_cr, max_cr (f64), the
// number of seeds (i32) and x, y, z of each (f64).
//
// Writes the label of each cell in each case to standard output (i32): the place of its
// seed in the list, from 0, or -1. With the argument `time`, the milliseconds that each
// case took go to standard error.
//
// With the argument `tops` a window (f64) stands in the place of the cases, and x, y, z of
// the tops that lasR's local_maximum finds in the cells are written (f64), in the order of
// their numbers: its file does not have those whose centre is beyond the box of the points
// (V383).

#include <algorithm>
#include <any>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <list>
#include <memory>
#include <sstream>
#include <string>
#include <vector>

#include "NA.h"
#include "nlohmann/json.hpp"

// The rasters, the connections and the list of maxima of the stages are not public.
#define private public
#define protected public
#include "localmaximum.h"
#include "regiongrowing.h"
#undef private
#undef protected

namespace {

template <typename T> std::vector<T> read(size_t n) {
  std::vector<T> values(n);
  if (fread(values.data(), sizeof(T), n, stdin) != n) {
    fprintf(stderr, "the input is too short\n");
    exit(1);
  }
  return values;
}

} // namespace

int main(int argc, char** argv) {
  const std::string mode = argc > 1 ? argv[1] : "";
  const auto size = read<int32_t>(2);
  const int ncols = size[0], nrows = size[1];
  const auto place = read<double>(3);
  const double west = place[0], north = place[1], res = place[2];
  const auto cells = read<float>((size_t)ncols * nrows);
  // A box a quarter of a cell inside the raster, which the grid of lasR aligns to it.
  const Raster grid(west + 0.25 * res, north - (nrows - 0.25) * res,
                    west + (ncols - 0.25) * res, north - 0.25 * res, res);
  if (grid.get_ncols() != ncols || grid.get_nrows() != nrows ||
      std::fabs(grid.get_xmin() - west) > 1e-6 || std::fabs(grid.get_ymax() - north) > 1e-6) {
    fprintf(stderr, "a grid of %d by %d cells\n", grid.get_ncols(), grid.get_nrows());
    return 1;
  }
  Progress progress;
  progress.set_display(false);
  progress.disable_check_interrupt(); // it asks R, which does not run here
  // The heights in a stage that has a raster, whichever it is.
  LASRregiongrowing heights;
  heights.set_uid("heights");
  heights.raster = Raster(grid);
  heights.raster.data = cells;

  if (mode == "tops") {
    LASRlocalmaximum stage;
    stage.set_uid("tops");
    stage.set_connection(&heights);
    stage.set_progress(&progress);
    stage.set_verbose(false);
    stage.set_ncpu(1);
    if (!stage.set_parameters({{"ws", read<double>(1)[0]}, {"min_height", 2.0}}) ||
        !stage.process())
      return 1;
    for (size_t i = 0; i < stage.lm.size(); i++) {
      const PointLAS& top = stage.lm[i];
      const double place[3] = {top.x, top.y, top.z};
      if (top.FID != i || fwrite(place, sizeof(double), 3, stdout) != 3) return 1;
    }
    return 0;
  }

  const int ncases = read<int32_t>(1)[0];
  for (int k = 0; k < ncases; k++) {
    const auto p = read<double>(4);
    const int count = read<int32_t>(1)[0];
    const auto seeds = read<double>(3 * (size_t)count);

    LASRregiongrowing stage;
    LASRlocalmaximum tops;
    tops.set_uid("tops");
    for (int i = 0; i < count; i++) {
      PointLAS top;
      top.x = seeds[3 * i];
      top.y = seeds[3 * i + 1];
      top.z = seeds[3 * i + 2];
      top.FID = i;
      tops.lm.push_back(top);
    }
    // Without it the stage warns through R, which does not run here.
    tops.set_connection(&heights);
    stage.set_connection(&heights);
    stage.set_connection(&tops);
    stage.set_progress(&progress);
    stage.set_verbose(false);
    const nlohmann::json parameters = {
        {"th_tree", p[0]}, {"th_seed", p[1]}, {"th_cr", p[2]}, {"max_cr", p[3]}};
    PointCloud* none = nullptr;
    const auto start = std::chrono::steady_clock::now();
    if (!stage.set_parameters(parameters) || !stage.process(none)) return 1;
    const std::chrono::duration<double, std::milli> taken =
        std::chrono::steady_clock::now() - start;
    if (mode == "time") fprintf(stderr, "%.1f\n", taken.count());

    std::vector<int32_t> labels(cells.size(), -1);
    for (size_t i = 0; i < stage.raster.data.size(); i++)
      if (stage.raster.data[i] != stage.raster.nodata) labels[i] = (int32_t)stage.raster.data[i];
    if (fwrite(labels.data(), sizeof(int32_t), labels.size(), stdout) != labels.size()) return 1;
  }
  return 0;
}
