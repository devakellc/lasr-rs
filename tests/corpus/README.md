# Corpus of lasR pipelines

Pipelines for the phase 2 stages of the specification (sections 8 and 8.1),
in lasR's JSON, made by lasR itself (plan 2.4, work package P0-2). They serve
the conformance tests of VF-2 and the check of decision D8
([check_keys.py](../../tools/reference/check_keys.py)).

Each case is two files:

- `<id>.R`, which builds the pipeline with lasR's R functions;
- `<id>.json`, the JSON lasR writes for it, generated: do not edit.

[handwritten/](handwritten) holds a few pipelines written by hand, **not by
lasR**, that omit keys lasR's builders always write, so that the defaults
lasR takes for them are pinned (EN-4), and that use forms lasR's builders
cannot write (a reader with circles and rectangles, `delete_points` without
condition, the algonames `reader_las` and `keep_attributes`). Each says so in
its `_comment` key; its other keys starting with `_` hold what the header of
an R case holds, and lasR ignores them. They do not count for decision D8.

[index.json](index.json) lists every case with the text of its header. It is
generated too.

## Writing a case

A case is a small R file evaluated in an environment whose parent is lasR's
namespace, so lasR's functions are called by name, exported or not (for
example `stop_if_chunk_id_below`). It sets three variables, as they would be
given to `lasR::exec(pipeline, on, with)`:

```r
# summarise on Example.las, one LAS 1.0 file of format 1, by file.
#
# Covers: reader by file, summarise without metrics (ST-3)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
```

`with$ncores` is required: lasR's default depends on the machine. Four
helpers give paths:

| Helper | Path under | Placeholder in the JSON |
|---|---|---|
| `fixture(...)` | `tests/data` of the repository | `@TESTDATA@` |
| `large(...)` | the data directory, `LASRUST_DATA` | `@DATA@` |
| `out(...)` | the output directory of the case | `@OUT@` |
| `copy(...)` | copies of files of `tests/data`, made for the case, each with the `.lax` beside it | `@COPY@` |

A case whose pipeline writes beside its inputs or into them, as `write_lax`
does, names them with `copy()`: `corpus.py` refuses others. A program that runs
the corpus and does not know `@COPY@` finds no such file, and so writes nothing
either; the test of `lasrust-cli` that runs it also looks that no file of
`tests/data` has changed at the end, also when a case has failed.

The header is a comment block: a description, then lines `Key: value`, a
value continuing on the next comment lines:

- `Covers:` the requirements of the specification the case exercises.
- `Golden: yes` when `tools/reference/golden.py` makes golden files of it;
  `Golden: yes, with standard output` keeps what lasR printed too.
- `Expect:` the outcome of the run, checked by the runner: `ok` (the
  default), `error, "<part of lasR's message>"`, or `crash, signal <n>`.
- `Deviations:` required. `none`, or the differences between lasR and the
  specification that touch the golden result, separated by `; `. Each is
  `<ids>: <what it touches> [<fields>]`: one identifier or several
  separated by `,` (a row of section 12 of the specification such as `V21`,
  an open question of section 14 such as `OQ-15`), a text, and between
  brackets the fields a test must not compare, separated by `, `, in the
  forms of [tests/golden/README.md](../golden/README.md) (JSON pointers into
  `result.json`, `<file>#header:<key>`, `<file>#records`,
  `<file>#attribute:<name>`, `<file>#points`, `<file>#order`,
  `<file>#band:<name>`). The
  cells of a `#band:` field are not written here: `run.sh cells` computes
  them (below). The CRS of summaries and rasters is not tagged here either:
  `golden.py` derives those entries from the CRS records of the sources.
  Everything goes into `tests/golden/manifest.json`.
- `Runs: <n>, <why>`, or `Runs: <n>, two values, <why>`, for a case whose rasters
  lasR does not repeat (V296): how many runs give the range of each cell that
  `golden.py` keeps, and whether a cell must have the lowest or the highest value
  of its range and none between. `run.sh run --ranges` runs it so often, and only
  then does `golden.py` write new ranges; otherwise, and with `--check`, each run
  must lie within those that are committed.
- `Shows:` what lasR did that the specification describes otherwise or not
  at all, as observed. Every row of section 12 it cites must also be named by
  a deviation of the case, from the `Deviations:` line or derived by
  `golden.py`; `corpus.py` and `golden.py` fail otherwise. V4 is the
  exception: the `.lax` files lasR writes beside its inputs leave no trace in
  the golden files.

## The JSON

`tools/reference/run.sh corpus` (see
[tools/reference/README.md](../../tools/reference/README.md)) evaluates every
case in the reference image and writes the JSON that `exec()` writes: the
same option parsing (`parse_options`), the same normalisation of input paths,
and lasR's own `generate_json()`. The JSON is then lasR's output byte for
byte, except that the absolute paths of inputs and outputs start with one of
the placeholders above, which the runner replaces:

- `@TESTDATA@` by the directory `tests/data`;
- `@DATA@` by the data directory;
- `@OUT@` by an empty directory made for the case, where its outputs go;
- `@COPY@` by a directory made for the case, with copies of the files that the
  JSON names under it, the paths being those of `tests/data`.

[cells/](cells) holds, per raster case, the cells in which lasrust is
expected to differ from lasR, per band, written by
[deviation_cells.py](../../tools/reference/deviation_cells.py)
(`run.sh cells`): it computes the raster the specification asks for from
the input points and compares it with lasR's. Do not edit them.

A placeholder only ever starts a JSON string. lasR's own name templates
(`*`, `{CHUNKNAME}`, `{XCENTER}` and the like) are left as they are.

lasR gives every stage a random `uid`. A new generation that differs from the
committed JSON only by its uids leaves the committed file as it is, so that
regenerating changes nothing when nothing changed.

## What the corpus covers

354 cases: 340 made by lasR and 14 hand-written; 341 have golden files, 13
check an error or a crash.

- The reader in its three forms (`reader_*`, `summarise_*`, `query_*`): by
  file, by grid (`chunk`), by query with circles and rectangles, queries
  over two tiles and over the edge of the catalog, and circles that hold the
  whole catalog box; LAS, LAZ with LAX, COPC, EPT, VPC and a directory;
  conditions with every operator, `|Z|` and aliases (`filter_operators`, and
  `filter_operators_synthetic` on a file of the repository), and with text
  after a number (`filter_text_after_number`); every LASlib flag of FX-7,
  alone and several together (`flag_*`); depth limits; the filter `head n`
  of lasR 0.23 (`reader_head*`).
- Every LAS version and point format read alone and written to LAS and LAZ
  (`summarise_formats`, `formats_write_*`), extra bytes of every type, read
  and written, with lasR's two fixtures of issue 320 (`extrabytes_*`), the
  CRS fixtures (`crs_*`: every kind of CRS record, a projection of
  user-defined keys on an EPSG geographic base, a WKT record with bytes after
  its first NUL or with NULs only beside key records, a WKT in an extended
  record beside key records, a WKT of the ESRI authority, a compound WKT 2
  with a code on its root only), the defect fixtures (`defect_*`, two of
  them also as LAZ in chunks of 10 points), and the LAS 1.5 files of
  LAStools, which lasrust refuses (`summarise_las15`).
- `info`, `summarise` with and without metrics, every metric function
  (`summarise_all_metrics`, `rasterize_all_metrics`, and
  `summarise_metrics_synthetic` on a file of the repository), metric names
  that go on after a number (`summarise_metrics_name_tail`), histograms of
  negative
  values, `delete_points` (algoname `filter`), `edit_attribute`,
  `add_extrabytes` (`add_attribute`), `remove_attribute(s)`,
  `keep_attributes`, `add_rgb`, `remove_rgb`, `set_crs` by code and by WKT,
  `stop_if` in both forms and in both modes, `nothing` in its three forms.
- `rasterize` without `connect`: metrics that stream and others, a window,
  `default_value`, merged, per-chunk, tags and `.vrt` outputs, circles at
  buffer 0 and 10, a window in one chunk and in three, two files of other
  scales in chunks, tiles around an empty corner, points on cell lines,
  negative coordinates, `dsm()`.
- The stages of phase 3, on one thread. `load_matrix` and `transform_with` a
  matrix (`transform_matrix_*`, `load_matrix_check`); `load_raster` with a file
  on the grid, one beside it with two bands, and one that meets no chunk
  (`load_raster_*`); `triangulate` and rasters of it, whole and in chunks, with
  `max_edge` above and below 0, of an attribute, of no ground, on a lattice
  (`dtm_*`, `chm_tin_first`); `transform_with` a triangulation or a raster, also
  with no, one, two and collinear ground points (`normalize_*`); `focal_*`,
  `pit_fill_*` and `spikefree_*`, the last also on points of distinct heights;
  `filter_grid_*`, the three `sampling_*`, `sort_spatial` and the five
  `classify_*`, some with a filter or in chunks.
- Whole pipelines of those stages as users of lasR write them (`user_*`),
  after its README, tutorials and command line, over two tiles of 80 by 80 m
  that are in the repository (`tests/data/terrain`): noise, surface and terrain
  model; ground found and then modelled; heights normalised and written, in plots
  of an inventory too; a canopy model filled and smoothed; all products in one
  run. The random sampling and the trees of the originals are left out.
- The stages of phase 4, on one thread, their vectors as GeoJSON.
  `local_maximum` on points and on a raster (`tops_*`), with a table of
  windows, of an attribute, with a filter, above every height, in chunks and on
  two copies of a file; `region_growing` (`crowns_*`) from both kinds of tops,
  with other limits, with two seeds in a cell and in chunks; `hulls_*` with a
  triangulation and without; `triangulate` with an output (`mesh_*`); `svd_*`;
  and `neighborhood_*`, whose builder lasR does not export.
- `write_las` to LAS and LAZ, merged and per chunk, with and without
  `keep_buffer`, with `version` and `pdrf`, bounded COPC and EPT queries.
- `write_lax`, on copies of a LAZ and a LAS file (`tests/data/indexes`): beside
  and with `embedded`, on files without an index, with a good one that stays,
  and with a wrong one, which `overwrite` replaces and by which lasR else loses
  points (V86). The same run reads four rectangles by the index, one of them
  over both files; the golden files are the points found. The same rectangles
  by the indexes that lasR wrote (`lax_of_lasr*`), and, read by lasR, by those
  that lasrust wrote (`lax_of_lasr_rs*`). All but the two with a wrong index
  find the same points.
- The processing options (`processing_*`): the four strategies, `buffer`,
  `chunk`, `independent_files`, `noprocess`, `progress`, `verbose` and the
  three log files.
- Empty chunks, chunks that a stage empties and chunks with buffer points
  only, in every output; overlapping files; tiles that share an edge.
