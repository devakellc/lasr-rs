# Third-party code

Code translated from other projects (plan 2.2, decision D2). Each module
listed here names its origin and license in a comment at its top as well.

| Module | What | Origin | Commit | License |
|---|---|---|---|---|
| `crates/lasr-core/src/grid.rs` | Grid alignment and the cell of a point (spec DM-28, DM-29): `Grid::Grid(xmin, ymin, xmax, ymax, res)`, `Grid::cell_from_xy`, `floor_snapped`, `ROUNDANY` | lasR, `src/LASRcore/Grid.cpp`, `Grid.h` and `macros.h` | `c16f7aa9` (`v0.23`), the reference commit. Ported at `d106d8a4`: `Grid.h` and `macros.h` are the same at both commits, and `Grid.cpp` differs only in the constructor's check of the number of cells (`c16f7aa9` refuses more than `INT_MAX` cells), which `Grid::aligned` does not port (D28, V63); the golden table of `tests/golden/grid` is the same computed at either | GPL-3.0 |
| `crates/lasr-io/src/las/header.rs` | Which faults of a LAS header are errors and which are tolerated (spec IO-22, IO-24): `LASreaderLAS::open` and `LASheader::check` | LASlib, `src/vendor/LASlib/lasreader_las.cpp` and `lasdefinitions.hpp` of lasR | `c16f7aa9` (`v0.23`) | LGPL-2.1 |
| `crates/lasr-io/src/las/records.rs` | Variable-length records that the header counts but that do not fit before the points, and payloads cut at the point data, with a warning (IO-24) | LASlib, `src/vendor/LASlib/lasreader_las.cpp` of lasR | `c16f7aa9` (`v0.23`) | LGPL-2.1 |
| `crates/lasr-core/src/attribute.rs` (`extra_bytes_size`) | The size of an extra-bytes descriptor, deprecated and reserved types included (`LASattribute::get_size`) | LASzip, `src/vendor/LASzip/lasattributer.hpp` of lasR | `c16f7aa9` (`v0.23`) | Apache-2.0 |
| `crates/lasr-io/src/las/extra_bytes.rs` | Several extra-bytes records, each cut into its own whole descriptors, the bytes after its last whole one ignored, read one after the other (LASlib, as patched for rlas, `lasreader_las.cpp` lines 935 to 948); a typed attribute that the records do not hold read as 0 (lasR issue 117, `LASio.cpp`, `populate_header`), here at most 16 of them | LASlib, `src/vendor/LASlib/lasreader_las.cpp`; lasR, `src/LASRreaders/LASio.cpp` | `c16f7aa9` (`v0.23`) | LGPL-2.1; GPL-3.0 |
| `crates/lasr-io/src/las/format.rs` | The sizes of the standard fields of point formats 0 to 10 (`LASzip::setup`) | LASzip, `src/vendor/LASzip/laszip.cpp` of lasR | `c16f7aa9` (`v0.23`) | Apache-2.0 |
