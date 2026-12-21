# Third-party code

Code translated from other projects (plan 2.2, decision D2). Each module
listed here names its origin and license in a comment at its top as well.

| Module | What | Origin | Commit | License |
|---|---|---|---|---|
| `crates/lasr-core/src/grid.rs` | Grid alignment and the cell of a point (spec DM-28, DM-29): `Grid::Grid(xmin, ymin, xmax, ymax, res)`, `Grid::cell_from_xy`, `floor_snapped`, `ROUNDANY` | lasR, `src/LASRcore/Grid.cpp`, `Grid.h` and `macros.h` | `d106d8a4`; these functions are unchanged at `c16f7aa9` | GPL-3.0 |
