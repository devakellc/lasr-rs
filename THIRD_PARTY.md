# Third-party code

Code translated from other projects (plan 2.2, decision D2). Each module
listed here names its origin and license in a comment at its top as well.

| Module | What | Origin | Commit | License |
|---|---|---|---|---|
| `crates/lasr-core/src/grid.rs` | Grid alignment and the cell of a point (spec DM-28, DM-29): `Grid::Grid(xmin, ymin, xmax, ymax, res)`, `Grid::cell_from_xy`, `floor_snapped`, `ROUNDANY` | lasR, `src/LASRcore/Grid.cpp`, `Grid.h` and `macros.h` | `d106d8a4`. At `c16f7aa9` the alignment and the cells are the same; the constructor's check of the number of cells changed (it refuses more than `INT_MAX` cells), which `Grid::aligned` does not port | GPL-3.0 |
