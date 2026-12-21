# Third-party code

Code translated from other projects (plan 2.2, decision D2). Each module
listed here names its origin and license in a comment at its top as well.

| Module | What | Origin | Commit | License |
|---|---|---|---|---|
| `crates/lasr-core/src/grid.rs` | Grid alignment and the cell of a point (spec DM-28, DM-29): `Grid::Grid(xmin, ymin, xmax, ymax, res)`, `Grid::cell_from_xy`, `floor_snapped`, `ROUNDANY` | lasR, `src/LASRcore/Grid.cpp`, `Grid.h` and `macros.h` | `c16f7aa9` (`v0.23`), the reference commit. Ported at `d106d8a4`: `Grid.h` and `macros.h` are the same at both commits, and `Grid.cpp` differs only in the constructor's check of the number of cells (`c16f7aa9` refuses more than `INT_MAX` cells), which `Grid::aligned` does not port (D28, V63); the golden table of `tests/golden/grid` is the same computed at either | GPL-3.0 |
