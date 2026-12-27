# Third-party code

Code translated from other projects (plan 2.2, decision D2). Each module
listed here names its origin and license in a comment at its top as well.

| Module | What | Origin | Commit | License |
|---|---|---|---|---|
| `crates/lasrust-core/src/grid.rs` | Grid alignment and the cell of a point (spec DM-28, DM-29): `Grid::Grid(xmin, ymin, xmax, ymax, res)`, `Grid::cell_from_xy`, `floor_snapped`, `ROUNDANY` | lasR, `src/LASRcore/Grid.cpp`, `Grid.h` and `macros.h` | `c16f7aa9` (`v0.23`), the reference commit. Ported at `d106d8a4`: `Grid.h` and `macros.h` are the same at both commits, and `Grid.cpp` differs only in the constructor's check of the number of cells (`c16f7aa9` refuses more than `INT_MAX` cells), which `Grid::aligned` does not port (D28, V63); the golden table of `tests/golden/grid` is the same computed at either | GPL-3.0 |
| `crates/lasrust-engine/src/plan/` | The chunks of a run: the squares that make one, their order, names and indexes, the core region of a query and when a disc becomes a rectangle (spec DM-17 to DM-19), but not the rounding of the centres of the squares to 0.0001 (V201): `FileCollection::set_chunk_size`, `get_chunk`, `get_chunk_with_query`, `get_chunk_regular` | lasR, `src/LASRcore/FileCollection.cpp` and `FileCollection.h` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-engine/src/raster/`, `Grid::aligned_with_margin` in `crates/lasrust-core/src/grid.rs` | The window of a chunk with its buffer cells, the mask of a circle, the cells that the window of a point meets and the grid of a run with queries (spec DM-27, DM-30, DM-31, FX-15): `Raster::set_chunk`, `Raster::write`, `Grid::get_cells`, `Engine::parse` | lasR, `src/LASRcore/Raster.cpp`, `Grid.cpp` and `parser.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-core/src/alias.rs` | The aliases of the canonical attributes (spec DM-5, appendix A): `attribute_map` | lasR, `src/LASRreaders/PointSchema.h` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/filter/condition.rs`, `filter/mod.rs` | The grammar of conditions, the order of the operators, the comparisons by which a point is dropped, and what tells a condition from flags and `head n` (spec FX-1 to FX-3, FX-16): `FilterParser::parse`, the `Condition` classes; `LASRlasreader::set_chunk`, `LASio::query` | lasR, `src/LASRcore/PointFilter.cpp`, `src/LASRstages/readlas.cpp`, `src/LASRreaders/LASio.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/filter/flags.rs` | The arguments, the bounds and the combination of the reader flags (spec FX-7): `LASfilter::parse` and the criteria of its flags; `LASpoint::get_scan_angle` | LASlib and LASzip, `src/vendor/LASlib/lasfilter.cpp` and `src/vendor/LASzip/laspoint.hpp` of lasR | `c16f7aa9` (`v0.23`) | LGPL-2.1; Apache-2.0 |
| `crates/lasrust-algo/src/metric.rs` | The names and formulas of the metrics (spec FX-10, FX-11): `MetricManager` | lasR, `src/LASRcore/Metrics.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/counts.rs` | What `summarise` counts and the bins of its histograms (spec ST-3): `LASRsummary::process`, `merge` | lasR, `src/LASRstages/summary.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/delaunay/` | The Delaunay triangulation: the sweep by distance from a centre, the hull with its hash and the turning of sides (spec AL-1): `Delaunator::Delaunator`, `legalize`, `hash_key`, `add_triangle`, `link`. The tests of `clockwise` and `in_circle` are not ported; the sweep differs as the head of `sweep.rs` says | delaunator, as patched in lasR, `src/vendor/delaunator/delaunator.cpp` | `c16f7aa9` (`v0.23`) | MIT, Copyright (c) 2018 Volodymyr Bilonenko |
| `crates/lasrust-algo/src/delaunay/incremental.rs` | The Delaunay triangulation to which points are added, with triangles that can be frozen (spec AL-6 to AL-8): the outer square, `addPointInside`, `addPointInEdge`, `legalize`, `flip` and the frozen triangles of `Triangulation`. The tests, the search for a triangle and the notes of changes are not ported | hporro, as changed in lasR, `src/vendor/hporro/delaunay.cpp` and `delaunay.h` | `c16f7aa9` (`v0.23`) | MIT, Copyright (c) 2020 Heinich Porro, Copyright (c) 2026 Jean-Romain Roussel |
| `crates/lasrust-algo/src/spikefree.rs` | The surface of `spikefree` (spec AL-9): the points that go in first, the rule that freezes a triangle, the freeze distance from the density: `Spikefree::Spikefree`, `pre_insert_point`, `pre_tin`, `insert_point`, `freeze`, `get_z`; and the cells for them, `Grid` of hporro's `index.cpp` | Spikefree of lasR, `src/vendor/spikefree/Spikefree.cpp` and `Spikefree.h`; hporro, as changed in lasR | `c16f7aa9` (`v0.23`) | MIT, Copyright (c) 2026 Jean-Romain Roussel; hporro as above |
| `crates/lasrust-algo/src/spikefree.rs` | What the stage does with the parameters, the order of the points and the centres of the cells: `LASRspikefree::process`, `Grid::x_from_col`, `y_from_row` | lasR, `src/LASRstages/spikefree.cpp`, `src/LASRcore/Grid.h` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/ptd/` | The progressive densification (spec AL-10): `insert_point`, `make_seeds`, `make_buffer`, `tin_densify`, `detect_spikes` and `axelsson_metrics` of `PTD`. The cells of changes and the searches are not ported | lasR's PTD, `src/vendor/ptd/PTD.cpp`, with `Grid` of `src/vendor/hporro/index.cpp` | `c16f7aa9` (`v0.23`) | MIT, Copyright (c) 2026 Jean-Romain Roussel |
| `crates/lasrust-algo/src/ptd/like_cpp.rs` | The steps of `std::sort`, `std::uniform_real_distribution` and `std::uniform_int_distribution`, written anew so that they give the same results | libstdc++ of GCC, `bits/stl_algo.h`, `bits/stl_heap.h`, `bits/random.tcc` and `bits/uniform_int_dist.h` | 13.3.0 | GPL-3.0 with the GCC Runtime Library Exception 3.1, and the notices of Hewlett-Packard and Silicon Graphics below |
| `crates/lasrust-algo/src/attributes.rs` | Which names a stage that adds, edits, keeps or removes attributes accepts, and the value an edit stores (spec ST-4 to ST-7) | lasR, `src/LASRstages/addattribute.cpp`, `edit.cpp` and `addrgb.h`, `src/LASRcore/PointCloud.cpp`, `src/LASRreaders/PointSchema.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/focal.rs` | The window of `focal`, its order and its functions (spec ST-21): `Raster::focal`, `LASRfocal` | lasR, `src/LASRcore/Raster.cpp` and `src/LASRstages/focal.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/crowns.rs` | The growth of crowns (spec FX-33), the order of the regions, of their cells and of the neighbours, and the arithmetic of the limits: `LASRregiongrowing::process`, `Grid::get_adjacent_cells` | lasR, `src/LASRstages/regiongrowing.cpp`, `src/LASRcore/Grid.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/lookup.rs` | The value of a raster at a point (spec ST-13): that of its cell, between four centres, or of the nearest cell with one: `Raster::get_value_bilinear`, `Grid::four_local_neighbours`, `LASRtransformwith::process`. The search for the nearest cell is not ported | lasR, `src/LASRcore/Raster.cpp`, `Grid.cpp` and `src/LASRstages/transformwith.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/pit_fill.rs` | The filling of cavities and spikes (spec ST-22): `chm_prep` and its functions, by Benoît St-Onge, Geophoton inc. | [chm_prep](https://github.com/Geophoton-inc/chm_prep), version of 2 October 2023, with the changes of lasR, `src/vendor/geophoton/chm_prep.cpp` and `src/LASRstages/pitfill.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/sampling.rs`, `sampling/poisson.rs`, `isolated.rs`, `sorting.rs` | Which points the stages on voxels and cells keep, classify and in which order they put them (spec FX-17 to FX-22): `LASRsamplingvoxels`, `LASRsamplingpixels`, `LASRsamplingpoisson`, `LASRfiltergrid`, `LASRivf` and `LASRsort`, but not their registries of voxels nor their random numbers | lasR, `src/LASRstages/sampling.cpp`, `filter.cpp`, `ivf.cpp` and `sort.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-algo/src/sampling.rs`, `latest` | Which points of a cell are of its last acquisition (spec FX-36): the stage `keep_latest` | a fork of lasR, [devakellc/lasR](https://github.com/devakellc/lasR), `src/LASRstages/sampling.cpp` | `8c038488` | GPL-3.0 |
| `crates/lasrust-algo/src/walker.rs` | The crowns of trees by random walkers (spec FX-37): the graph, its weights, the windows and the relaxation of `LASRrandomwalker` | a fork of lasR, [devakellc/lasR](https://github.com/devakellc/lasR), `src/LASRstages/randomwalker.cpp` | `8c038488` | GPL-3.0 |
| `crates/lasrust-algo/src/layers.rs` | The tops of trees in the layers of a canopy (spec FX-38): the layers, the candidates, the rules by depth and the choice of `LASRmultichm` | a fork of lasR, [devakellc/lasR](https://github.com/devakellc/lasR), `src/LASRstages/multichm.cpp` | `8c038488` | GPL-3.0 |
| `crates/lasrust-engine/src/pipeline/area.rs` | The polygons that clip a reader (spec ST-41): the index by bands, the tests of points and boxes, and the split of the boxes of `PolygonShape` and `wkt_part_bboxes` | a fork of lasR, [devakellc/lasR](https://github.com/devakellc/lasR), `src/LASRcore/Shape.cpp` | `8c038488` | GPL-3.0 |
| `crates/lasrust-algo/src/csf.rs`, `csf/` | The cloth simulation of `classify_with_csf` (spec ST-18): `CSF`, `Cloth`, `Particle`, `Rasterization` and `c2cdist` of the CSF library by W. Zhang, J. Qi and others (Copyright 2017 State Key Laboratory of Remote Sensing Science, Institute of Remote Sensing Science and Engineering, Beijing Normal University), rewritten in Rust and changed as the head of the module says; the defaults of `LASRcsf` | [CSF](https://github.com/jianboqi/CSF) as lasR ships it, `src/vendor/csf` of lasR; lasR, `src/LASRstages/csf.cpp` | `c16f7aa9` (`v0.23`) | Apache-2.0; GPL-3.0 |
| `crates/lasrust-io/src/las/header.rs` | Which faults of a LAS header are errors and which are tolerated (spec IO-22, IO-24): `LASreaderLAS::open` and `LASheader::check` | LASlib, `src/vendor/LASlib/lasreader_las.cpp` and `lasdefinitions.hpp` of lasR | `c16f7aa9` (`v0.23`) | LGPL-2.1 |
| `crates/lasrust-io/src/las/records.rs` | Variable-length records that the header counts but that do not fit before the points, and payloads cut at the point data, with a warning (IO-24) | LASlib, `src/vendor/LASlib/lasreader_las.cpp` of lasR | `c16f7aa9` (`v0.23`) | LGPL-2.1 |
| `crates/lasrust-core/src/attribute.rs` (`extra_bytes_size`) | The size of an extra-bytes descriptor, deprecated and reserved types included (`LASattribute::get_size`) | LASzip, `src/vendor/LASzip/lasattributer.hpp` of lasR | `c16f7aa9` (`v0.23`) | Apache-2.0 |
| `crates/lasrust-io/src/las/extra_bytes.rs` | Several extra-bytes records, each cut into its own whole descriptors, the bytes after its last whole one ignored, read one after the other (LASlib, as patched for rlas, `lasreader_las.cpp` lines 935 to 948); a typed attribute that the records do not hold read as 0 (lasR issue 117, `LASio.cpp`, `populate_header`), here at most 16 of them | LASlib, `src/vendor/LASlib/lasreader_las.cpp`; lasR, `src/LASRreaders/LASio.cpp` | `c16f7aa9` (`v0.23`) | LGPL-2.1; GPL-3.0 |
| `crates/lasrust-io/src/las/format.rs` | The sizes of the standard fields of point formats 0 to 10 (`LASzip::setup`) | LASzip, `src/vendor/LASzip/laszip.cpp` of lasR | `c16f7aa9` (`v0.23`) | Apache-2.0 |
| `crates/lasrust-io/src/las/laz.rs` | The items LASzip writes for each point format and the checks of a LASzip record against the record length and between its items (`LASzip::setup`, `LASzip::check`, `check_item`, `check_items`); where the chunk table is found, the offsets −1 and of the start of the point data, version 0, increasing chunk starts, and fixed-size chunks read one after the other when the table cannot be used (`LASreadPoint::read_chunk_table`, `LASreadPoint::read`); the decoding of the entries of the table with the arithmetic decoder and integer decompressor of laz (`ChunkTable::read`), and the count a layered chunk stores after its first point (`LayeredPointRecordDecompressor`) | LASzip, `src/vendor/LASzip/laszip.cpp` and `lasreadpoint.cpp` of lasR; the crate laz, `src/laszip/chunk_table.rs` and `src/record.rs` | `c16f7aa9` (`v0.23`); laz 0.14.0 | Apache-2.0 |
| `crates/lasrust-io/src/las/lax.rs`, `lax/quadtree.rs` | The reading of a `.lax` file and the intervals of records of a region (spec IO-48): `LASindex::read`, `intersect_rectangle`, `intersect_circle` and `merge_intervals`; `LASquadtree::read`, `manage_cell`, the cell indexes and the descent into the cells a region touches; `LASinterval::read`, `merge`; `FileExtSet`. Not ported: `intersect_tile`, which lasR does not call. The differences are V85 to V87 of the specification | LASzip, `src/vendor/LASzip/lasindex.cpp`, `lasquadtree.cpp`, `lasinterval.cpp` and `mydefs.cpp` of lasR | `c16f7aa9` (`v0.23`) | Apache-2.0 |
| `crates/lasrust-io/src/las/lax/writer.rs`, `lax/embedded.rs` | The making of an index (spec IO-71): the size of the cells and the numbers of points and intervals (`LASio::write_lax`); `LASindex::prepare`, `complete`, `write` and `append`; `LASquadtree::setup` and `manage_cell`; `LASinterval::add`, `merge_cells` and `merge_intervals`; the place of an index inside a LAZ file (`LASreaderLAS::open`) | lasR, `src/LASRreaders/LASio.cpp`; LASzip and LASlib, `src/vendor/LASzip/lasindex.cpp`, `lasquadtree.cpp` and `lasinterval.cpp`, `src/vendor/LASlib/lasreader_las.cpp` of lasR | `c16f7aa9` (`v0.23`) | GPL-3.0; Apache-2.0; LGPL-2.1 |
| `crates/lasrust-io/src/las/writer/mod.rs` | The choice of the point format and the version from the attributes, and which pairs are legal (`LASio::init`, `guess_point_data_format`; `write_las` in `api.cpp`) | lasR, `src/LASRreaders/LASio.cpp` and `src/LASRapi/api.cpp` | `c16f7aa9` (`v0.23`) | GPL-3 |
| `crates/lasrust-io/src/las/writer/records.rs` | The records of a source that are dropped (`LASreaderLAS::open`) and the extra-bytes descriptor of a typed attribute (`LASattribute`) | LASlib and LASzip, `src/vendor/LASlib/lasreader_las.cpp` and `src/vendor/LASzip/lasattributer.hpp` of lasR | `c16f7aa9` (`v0.23`) | LGPL-2.1; Apache-2.0 |
| `crates/lasrust-io/src/geotiff/overview.rs`, `cog.rs`, `directory.rs` | The overviews of a Cloud Optimized GeoTIFF, their sizes and the lines that describe the order of the file (spec IO-60): `GDALRegenerateOverviewsMultiBand` and its functions for each method, the kernels of `GWKGetFilterFunc`, `GDALCOGCreator` | [GDAL](https://github.com/OSGeo/gdal), `gcore/overview.cpp`, `alg/gdalwarpkernel.cpp`, `frmts/gtiff/cogdriver.cpp` | `v3.8.4` | MIT |
| `crates/lasrust-engine/src/pipeline/` | The rules of a pipeline document: which stages, keys, defaults and orders are accepted (`Engine::parse`, `api::execute`, `get_vector` and the `set_parameters` of the stages of phase 2), and the arguments and checks of the constructors | lasR, `src/LASRcore/parser.cpp`, `src/LASRcore/Stage.h`, `src/LASRapi/execute.cpp`, `api.h` and `api.cpp`, `src/LASRstages/` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-engine/src/result.rs` | The shape of the result JSON (`Engine::to_json`, `LASRsummary::to_json`, `StageWriter::to_json`) | lasR, `src/LASRcore/Engine.cpp`, `src/LASRcore/Stage.cpp`, `src/LASRstages/summary.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |
| `crates/lasrust-engine/src/output/`, `crates/lasrust-engine/src/progress.rs` | The tags of output names and their rounding (`StageWriter::make_output_name`, `clean_copc_ext`), the percentage of the progress file, the head of the log and the columns of the timings | lasR, `src/LASRcore/Stage.cpp`, `src/LASRcore/Profiler.cpp`, `src/LASRapi/execute.cpp`, `src/LASRstages/writelas.cpp` | `c16f7aa9` (`v0.23`) | GPL-3.0 |

## Notice of delaunator

Its license asks that this text stays with what was translated from it.

```text
MIT License

Copyright (c) 2018 Volodymyr Bilonenko

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Notice of hporro, PTD and Spikefree

Their licenses ask the same. Those of PTD and of Spikefree are this one with the
second of the two names alone.

```text
MIT License

Copyright (c) 2020 Heinich Porro
Copyright (c) 2026 Jean-Romain Roussel

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Notices of Hewlett-Packard and Silicon Graphics

`std::sort` of libstdc++ comes from their STL. `bits/stl_algo.h` and
`bits/stl_heap.h` carry these notices and ask that they stay; the first of the two
years of Silicon Graphics is that of `stl_algo.h`.

```text
Copyright (c) 1994
Hewlett-Packard Company

Permission to use, copy, modify, distribute and sell this software
and its documentation for any purpose is hereby granted without fee,
provided that the above copyright notice appear in all copies and
that both that copyright notice and this permission notice appear
in supporting documentation.  Hewlett-Packard Company makes no
representations about the suitability of this software for any
purpose.  It is provided "as is" without express or implied warranty.

Copyright (c) 1996, 1997
Silicon Graphics Computer Systems, Inc.

Permission to use, copy, modify, distribute and sell this software
and its documentation for any purpose is hereby granted without fee,
provided that the above copyright notice appear in all copies and
that both that copyright notice and this permission notice appear
in supporting documentation.  Silicon Graphics makes no
representations about the suitability of this software for any
purpose.  It is provided "as is" without express or implied warranty.
```

## Notice of GDAL

```text
MIT License

Copyright (c) 2000, Frank Warmerdam
Copyright (c) 2003, Frank Warmerdam <warmerdam@pobox.com>
Copyright (c) 2007-2010, 2008-2014, 2019, Even Rouault <even dot rouault at spatialys.com>

Permission is hereby granted, free of charge, to any person obtaining a
copy of this software and associated documentation files (the "Software"),
to deal in the Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, sublicense,
and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included
in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL
THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```
