// Runs the raster filters of lasR on rasters given to it (spec ST-21, ST-22):
// Raster::focal with the functions of the stage `focal`, and
// geophoton::chm_prep, which is all that the stage `pit_fill` does. Linked by
// raster_filter_cases.py against the lasR.so of the R package in the reference
// image, so that the code that runs is lasR's as it was built, not a copy.
//
// Reads from standard input, all little-endian: ncols, nrows (i32), the cells
// (f32, no data -9999), the number of cases (i32), and for each case 7 f64:
//
//   0 function size res 0 0 0          focal; the functions in the order below
//   1 lap_size thr_lap thr_spk med_size dil_radius 0   chm_prep
//
// Writes the cells of each result to standard output, one case after another.

#include <algorithm>
#include <any>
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

// The functions of LASRfocal and the cells of a Raster are private.
#define private public
#include "Raster.h"
#include "focal.h"
#undef private
#include "geophoton/chm_prep.h"

namespace {

template <typename T> std::vector<T> read(size_t n) {
  std::vector<T> values(n);
  if (fread(values.data(), sizeof(T), n, stdin) != n) {
    fprintf(stderr, "the input is too short\n");
    exit(1);
  }
  return values;
}

void write(const float* cells, size_t n) {
  if (fwrite(cells, sizeof(float), n, stdout) != n) exit(1);
}

} // namespace

int main() {
  const auto size = read<int32_t>(2);
  const int ncols = size[0], nrows = size[1];
  const auto cells = read<float>((size_t)ncols * nrows);
  const int ncases = read<int32_t>(1)[0];
  float (*const functions[])(std::vector<float>&) = {
      LASRfocal::mean, LASRfocal::median, LASRfocal::sum, LASRfocal::min,
      LASRfocal::max};

  for (int k = 0; k < ncases; k++) {
    const auto p = read<double>(7);
    if (p[0] == 0) {
      // A box a quarter of a cell inside the raster, which the grid of lasR
      // aligns to the raster.
      const double res = p[3];
      Raster raster(0.25 * res, 0.25 * res, (ncols - 0.25) * res,
                    (nrows - 0.25) * res, res);
      if (raster.get_ncols() != ncols || raster.get_nrows() != nrows) {
        fprintf(stderr, "a grid of %d by %d cells\n", raster.get_ncols(),
                raster.get_nrows());
        return 1;
      }
      raster.data = cells;
      raster.focal((float)p[2], functions[(int)p[1]]);
      write(raster.data.data(), raster.data.size());
    } else {
      float* out = geophoton::chm_prep(cells.data(), nrows, ncols, (int)p[1],
                                       (float)p[2], (float)p[3], (int)p[4],
                                       (int)p[5], NA_F32_RASTER);
      if (out == nullptr) return 1;
      write(out, cells.size());
      free(out);
    }
  }
  return 0;
}
