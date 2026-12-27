// Cases of grid alignment (spec DM-28) and of the cell of a point (DM-29),
// computed by lasR's own Grid: this program is compiled against lasR's
// src/LASRcore/Grid.cpp in the reference image by grid_cases.py, with the
// compiler and flags R built lasR with, and prints the table that
// tests/golden/grid/cells.txt holds. lasrust-core reads that table in a tier 1
// test (crates/lasrust-core/tests/grid_golden.rs).
//
// Lines, numbers printed with 17 significant digits so that they read back
// exactly:
//
//   G <grid> <xmin> <ymin> <xmax> <ymax> <res> <xmin'> <ymin'> <xmax'> <ymax'> <ncols> <nrows>
//   P <grid> <x> <y> <cell>
//
// A G line gives a box and a resolution, then the aligned edges and the
// size lasR's Grid(xmin, ymin, xmax, ymax, res) computes; the P lines after
// it give points and the cell Grid::cell_from_xy returns for them,
// row * ncols + col, or -1 outside the grid. The points cover halves,
// negative coordinates, points on cell lines (as computed in double, as a
// LAS coordinate written in decimal holds them, and within a few millionths
// of a cell of them, where lasR's snap acts), points on and beyond each
// outer edge, and large coordinates of real UTM northings. Coordinates that
// are not numbers are left out: lasR's result for them is undefined.

#include "Grid.h"

#include <cmath>
#include <cstdint>
#include <cstdio>
#include <limits>
#include <vector>

namespace {

struct Case {
  double xmin, ymin, xmax, ymax, res;
};

// Boxes and resolutions: lines on the edges, halves, negative coordinates,
// resolutions that do and do not divide the box, resolutions without an
// exact binary value, the benchmark tile of phase 0, the bcts tiles of
// lasR, UTM northings of both hemispheres, a box of one point.
const Case CASES[] = {
    {0, 0, 10, 10, 1},
    {0.3, 0.7, 9.6, 9.2, 1},
    {0.5, 0.5, 9.5, 9.5, 1},
    {-5, -5, 5, 5, 1},
    {-10.3, -20.7, -0.2, -5.1, 2},
    {0, 0, 10, 10, 3},
    {0, 0, 10, 10, 0.7},
    {0.05, 0.05, 1.95, 0.95, 0.1},
    {0, 0, 3, 3, 0.3},
    {-1.4, 2.8, 5.6, 9.8, 1.4},
    {1.2, -3.6, 7.2, 1.2, 1.2},
    {-0.01, -0.01, 0.01, 0.01, 0.01},
    {123.456, -987.654, 234.567, -876.543, 0.01},
    {0, 0, 0, 0, 1},
    {1000, 2000, 1100, 2100, 1},
    {1000, 2000, 1100, 2100, 7},
    {502500.01, 4378000, 503500, 4378999.99, 1},
    {502500.01, 4378000, 503500, 4378999.99, 0.1},
    {502500.01, 4378000, 503500, 4378999.99, 0.5},
    {502500.01, 4378000, 503500, 4378999.99, 7},
    {502500.01, 4378000, 503500, 4378999.99, 20},
    {885022.37, 629157.18, 885210.15, 629399.99, 1},
    {885022.37, 629157.18, 885210.15, 629399.99, 5},
    {885022.37, 629157.18, 885210.15, 629399.99, 7},
    {690000, 9990000, 691000, 9991000, 0.5},
    {300000, 5500000, 300100, 5500050, 0.25},
};

uint64_t state = 0x2545F4914F6CDD1DULL;

double uniform() {
  state ^= state << 13;
  state ^= state >> 7;
  state ^= state << 17;
  return (double)(state >> 11) * 0x1.0p-53;
}

void point(int id, const Grid& g, double x, double y) {
  std::printf("P %d %.17g %.17g %d\n", id, x, y, g.cell_from_xy(x, y));
}

// The coordinate a LAS file at scale 0.01 and offset 0 holds for v: the
// stored integer nearest to v / 0.01, then 0 + 0.01 * stored, as lasR
// computes a coordinate.
double decimal(double v) {
  return 0.0 + 0.01 * (double)std::llround(v / 0.01);
}

// Positions along one axis, from low to high: lines, near lines, halves.
std::vector<double> positions(double low, double high, double res, int cells) {
  std::vector<double> out;
  const int lines[] = {0, 1, cells / 2, cells - 1, cells};
  const double near[] = {-1.5e-6, -5e-7, 5e-7, 1.5e-6};
  for (int i : lines) {
    if (i < 0 || i > cells) continue;
    double line = low + i * res;
    out.push_back(line);
    out.push_back(decimal(line));
    for (double d : near) out.push_back(low + (i + d) * res);
    if (i < cells) out.push_back(low + (i + 0.5) * res);
  }
  const double inf = std::numeric_limits<double>::infinity();
  for (double v : {low, high}) {
    out.push_back(std::nextafter(v, -inf));
    out.push_back(std::nextafter(v, inf));
  }
  out.push_back(low - res);
  out.push_back(high + res);
  return out;
}

}  // namespace

int main() {
  std::printf(
      "# Grid alignment (DM-28) and cells of points (DM-29) computed by lasR's Grid\n"
      "# (src/LASRcore/Grid.cpp, Grid.h, macros.h) in the reference image, by\n"
      "# tools/reference/grid_cases.cpp. Written by tools/reference/grid_cases.py;\n"
      "# do not edit. Format: see grid_cases.cpp.\n");
  const double inf = std::numeric_limits<double>::infinity();
  int id = 0;
  for (const Case& c : CASES) {
    Grid g(c.xmin, c.ymin, c.xmax, c.ymax, c.res);
    const double x0 = g.get_xmin(), x1 = g.get_xmax();
    const double y0 = g.get_ymin(), y1 = g.get_ymax();
    const double r = g.get_xres();
    const int ncols = g.get_ncols(), nrows = g.get_nrows();
    std::printf("G %d %.17g %.17g %.17g %.17g %.17g %.17g %.17g %.17g %.17g %d %d\n", id,
                c.xmin, c.ymin, c.xmax, c.ymax, c.res, x0, y0, x1, y1, ncols, nrows);
    // Points on vertical lines at the middle of a row, and on horizontal
    // lines at the middle of a column; rows count from the north.
    const double xmid = x0 + (ncols / 2 + 0.5) * r;
    const double ymid = y1 - (nrows / 2 + 0.5) * r;
    for (double x : positions(x0, x1, r, ncols)) point(id, g, x, ymid);
    for (double y : positions(y0, y1, r, nrows)) point(id, g, xmid, y);
    // Corners, on and just beyond them, and coordinates that are not finite.
    for (double x : {x0, x1, std::nextafter(x0, -inf), std::nextafter(x1, inf)})
      for (double y : {y0, y1, std::nextafter(y0, -inf), std::nextafter(y1, inf)})
        point(id, g, x, y);
    point(id, g, inf, ymid);
    point(id, g, -inf, ymid);
    point(id, g, xmid, inf);
    // Random points from one cell outside to one cell inside the grid, and
    // the same as a LAS coordinate in decimal holds them.
    for (int i = 0; i < 12; i++) {
      double x = x0 - r + uniform() * (x1 - x0 + 2 * r);
      double y = y0 - r + uniform() * (y1 - y0 + 2 * r);
      point(id, g, x, y);
      point(id, g, decimal(x), decimal(y));
    }
    id++;
  }
  return 0;
}
