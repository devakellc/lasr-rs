# Pipelines

A pipeline is a JSON file that says which files of points to read and what to do
with them, stage after stage: find the ground, make a terrain model, find trees,
write a part. `lasrust run` runs it. This is how to write one by hand, and the
reference of all that can stand in it.

You know lasR and have a pipeline of R or Python? Start at
[From R or Python](#from-r-or-python): it runs as it is, as far as its stages
are built, and [Differences from lasR](#differences-from-lasr) says what is not
the same.

- [A first pipeline](#a-first-pipeline)
- [What do you want?](#what-do-you-want): from a wish to the stages
- [Recipes](#recipes): terrain, ground, trees, plots, tiles, servers
- [The file](#the-file)
- [The sources](#the-sources): `build_catalog`
- [Chunks and the buffer](#chunks-and-the-buffer): what differs with the chunks,
  units, threads
- [Processing](#processing): threads, progress and logs
- [Filters](#filters)
- [Metrics](#metrics)
- [Names of the outputs](#names-of-the-outputs): one file, or one for each chunk
- [The stages](#the-stages), by the alphabet
- [Running a pipeline](#running-a-pipeline): options, memory, result, report,
  exit status
- [What the warnings mean](#what-the-warnings-mean), and whether to worry
- [From R or Python](#from-r-or-python): the functions of lasR and what they are
  here
- [Stages of lasR that are not here](#stages-of-lasr-that-are-not-here)
- [Differences from lasR](#differences-from-lasr)

Each example runs as it stands on two small tiles in `tiles/`, `west.las` and
`east.las`, which `tiles.vpc` lists, or on `forest.copc.laz` and the same points
as an EPT dataset, `forest-ept/`. The tiles have few points, far apart, so
lengths such as a `res` of 10 are for them and no advice for your data. To try
the examples, take the files from the repository: `edges/tiles/`,
`edges/tiles.vpc`, `pdrf6/dataset.copc.laz` and `pdrf6/ept/` in
[tests/data/synthetic](../tests/data/synthetic). Two tiles of a real survey,
with ground, water and trees, are in
[tests/data/terrain](../tests/data/terrain).

<!-- For who adds a stage: it gets a section of its own under "The stages", at
its place in the alphabet behind the reader, with a heading that is the
`algoname` in backticks, a sentence on what it does, the table of its keys with
their defaults, what it needs, an example, and "Unlike lasR" when a user would
notice. It leaves the list of "Stages of lasR that are not here". A test
(crates/lasrust-cli/tests/documents.rs) runs every block of JSON that has a
`pipeline`, in a directory with the files that it names at its top, and fails
when one gives an error or a warning. A block that is an array is what the
example before it gives, compared whole. An example with an address (`://`) is
read and not run; a line of a `sh` block that starts `lasrust` runs with the example
before it as `pipeline.json`. The words of the warnings must be those of the
program. The test also fails when a stage that
runs has no section with an example of its own, and when the keys or the
defaults of its table are not those of the code. -->

## A first pipeline

You have a directory with tiles, LAS or LAZ files, here `tiles/`. First see what
is in them:

```sh
lasrust info tiles/
```

It prints the extent, the number of points and the CRS of each file, from the
headers alone. The unit of the CRS is that of nearly every length in a pipeline:
metres, or feet where the data are in feet.

Then write this as `pipeline.json`:

```json
{
  "processing": {"ncores": 4},
  "pipeline": [
    {"algoname": "build_catalog", "files": ["tiles/"]},
    {"algoname": "reader", "filter": "Classification != 7"},
    {"algoname": "summarise"},
    {"algoname": "rasterize", "res": 10, "method": "max", "output": "top.tif"}
  ]
}
```

- `build_catalog` names the files: every LAS and LAZ file of the directory.
- `reader` reads them and leaves out the points of class 7, which is noise.
- `summarise` counts the points, by class and by return.
- `rasterize` writes the highest point of each cell of 10 by 10 to a GeoTIFF,
  which QGIS and R open. Where your points are nearer to each other take a
  smaller `res`, such as 2.

`ncores` is the number of threads. See what a run would do, and run it:

```sh
lasrust plan pipeline.json
lasrust run pipeline.json --result result.json
```

`lasrust plan` reads no point. It finds the mistakes in a pipeline and prints what
the run will read and how much memory it needs, beginning with:

```text
mode         streaming, in batches of points
threads      4
memory       16.0 GiB, of which 15.0 GiB for chunks
             3.5 MiB to finish files, after the last chunk
buffer       0
sources      2
chunks       2
```

A chunk is a part of the area that is worked on as a whole, here one file. When
the files are large, read [Chunks and the buffer](#chunks-and-the-buffer) next.

`lasrust run` shows its progress and writes `top.tif`. The counts, and the names of
the files that were written, are the result, here in `result.json`; without
`--result` they go to standard output. Lines that start with `warning:` name
something to look at, and the run goes on; one that starts with `error:` says
why it ended.

## What do you want?

| Wish | Stages |
|---|---|
| Know what is in the files | `lasrust info`, [`summarise`](#summarise) |
| Find noise, and leave it out | [`classify_with_sor`](#classify_with_sor), [`classify_with_ivf`](#classify_with_ivf) or [`classify_with_ipf`](#classify_with_ipf), then [`filter`](#filter) |
| Find the ground | [`classify_with_ptd`](#classify_with_ptd) or [`classify_with_csf`](#classify_with_csf). Most delivered tiles have it classified already: [how to see it](#from-points-to-a-terrain-model), and [the recipe](#when-the-ground-is-not-classified) |
| A terrain, a surface or a canopy height model | [From points to a terrain model](#from-points-to-a-terrain-model) |
| Heights above the ground in place of altitudes | [`triangulate`](#triangulate) and [`transform_with`](#transform_with) |
| Terrain, canopy and trees together | [The recipe](#terrain-heights-and-trees-in-one-run) |
| A canopy model without holes or pits | [`spikefree`](#spikefree); for dense points also [`rasterize`](#rasterize) and [`pit_fill`](#pit_fill) |
| Density, intensity or any other metric as a raster | [`rasterize`](#rasterize) with a [metric](#metrics) |
| Trees and their crowns, as a raster or polygons | [The recipe](#terrain-heights-and-trees-in-one-run), with [`local_maximum`](#local_maximum) and [`region_growing`](#region_growing) or [`random_walker`](#random_walker) |
| Trees under the crowns of others | [`multichm`](#multichm) |
| Only the last flight where several overlap | [`keep_latest`](#keep_latest) |
| The number of its tree for each point | [The recipe](#points-that-know-their-tree) |
| What the points around each tree are like | [`neighborhood_metrics`](#neighborhood_metrics) |
| Cut out plots | [The recipe](#cut-out-plots): the discs or rectangles of the [`reader`](#reader), and [`write_las`](#write_las) |
| Other tiles, one file from many, another format | `chunk` of [`build_catalog`](#the-sources), and [`write_las`](#write_las) |
| COPC for a viewer or the web | [`write_las`](#write_las) to a `.copc.laz` file: [the recipe](#clean-points-as-one-copc-file) |
| Fewer points | [`sampling_voxel`](#sampling_voxel), [`sampling_pixel`](#sampling_pixel), [`sampling_poisson`](#sampling_poisson) or [`filter_grid`](#filter_grid) |
| Lines, planes and other shapes | [`svd`](#svd) |
| Change a class or another attribute | [`edit_attribute`](#edit_attribute), [`add_attribute`](#add_attribute), [`keep_attributes`](#keep_attributes) |
| Move or turn the points | [`load_matrix`](#load_matrix) and [`transform_with`](#transform_with) |
| Take the points to another CRS | [`transform_crs`](#transform_crs) |
| Smooth a raster | [`focal`](#focal) |
| A raster for a web map | [`write_cog`](#write_cog) |
| The outline of the data, or an index of the tiles | [`hulls`](#hulls): [the recipe](#an-index-of-the-tiles) |
| One file that stands for all tiles, as for QGIS | [`write_vpc`](#write_vpc) |
| Read from a server, a bucket or an EPT dataset | [The recipe](#data-on-a-server) |
| Quicker queries of LAS and LAZ files | [`write_lax`](#write_lax) |
| The points themselves, in Python | [`callback`](#callback) |

## Recipes

Pipelines for common wishes, each to be copied and changed. The names of the
files that they write are in their `output`.

### From points to a terrain model

Most delivered files have their ground classified. To see whether yours do, run
the [first pipeline](#a-first-pipeline) and look at `npoints_per_class` in what
`summarise` gives: `[2, 5820]` are 5,820 points of class 2, the ground, and
class 9 is water. If there is no class 2,
[find the ground](#when-the-ground-is-not-classified) first.

This makes three rasters of 1 m: the terrain model from the ground, the surface
model from the highest points, and the canopy height model from their heights
above the terrain. Put your directory, such as `"tiles/"`, in the place of the
file:

```json
{
  "processing": {"ncores": 4},
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader", "filter": "Classification != 7"},
    {"algoname": "triangulate", "uid": "ground", "max_edge": 0,
     "use_attribute": "Z", "filter": "Classification %in% 2 9"},
    {"algoname": "rasterize", "uid": "terrain", "connect": "ground", "res": 1,
     "output": "dtm.tif"},
    {"algoname": "rasterize", "res": 1, "method": "max", "output": "dsm.tif"},
    {"algoname": "transform_with", "connect": "terrain"},
    {"algoname": "rasterize", "res": 1, "method": "max", "output": "chm.tif"}
  ]
}
```

- The `filter` of the reader leaves out class 7, noise, which would stand in the
  surface model.
- [`triangulate`](#triangulate) joins the points of the ground and the water,
  and `rasterize` with [`connect`](#rasterize) reads the heights between them,
  so that the terrain model has no holes under trees.
- [`transform_with`](#transform_with) takes the terrain model from the height of
  every point, for all stages after it, so that the last `rasterize` gives
  heights above the ground. A [`write_las`](#write_las) or a
  [`summarise`](#summarise) there gets such heights too. To take the heights
  from the triangles and not from a raster of them, as the `normalize()` of lasR
  does, name the `triangulate` in the `connect` of `transform_with`: the values
  differ a little, most where the ground bends sharply.
- Each file is a chunk, and the ground of its neighbours is read by itself. A
  run by files often warns of cells that could change: see
  [what the warnings mean](#what-the-warnings-mean).

**Holes in the surface and the canopy model** are cells without a point. Choose
`res` by the `density` that `summarise` gives, so that a cell has about four
points: 2 divided by the square root of the density. For 4 points on each square
metre that is 1 m, for 1 point 2 m. On three files of 0.9, 1.5 and 4.6 points
such a `res` gave a value to about 83, 93 and 100 % of the cells, and one of 1 m
on the first of them to 54 %. A `window` of twice the `res` in the `rasterize`
fills more of them, and [`spikefree`](#spikefree) in the place of the
`rasterize` leaves none.

[`pit_fill`](#pit_fill) is for another fault, the pits where the first return
came from below the top of a crown, and for dense points: beside larger holes it
takes the value from cells that have one, so that the 54 % became 38 %.

### When the ground is not classified

This finds the ground and writes each file again, into the directory `ground/`,
from which the other recipes can then read:

```json
{
  "processing": {"ncores": 4},
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "classify_with_sor", "k": 8, "m": 6, "class": 18},
    {"algoname": "filter", "filter": "Classification %in% 7 18"},
    {"algoname": "classify_with_ptd"},
    {"algoname": "write_las", "output": "ground/*.laz"}
  ]
}
```

- [`classify_with_sor`](#classify_with_sor) gives class 18 to isolated points,
  and [`filter`](#filter) deletes them, and those of class 7, before the ground
  is looked for: a point far below it would be taken for the ground. `k` 8 and
  `m` 6 are what the functions of lasR write; the defaults took 12 to 15 times
  as many points on three files.
- [`classify_with_ptd`](#classify_with_ptd) finds the ground, and sets the
  points of class 2 to 1 first: a ground that the files have is lost, and water,
  class 9, can become ground. [`classify_with_csf`](#classify_with_csf) is
  quicker on dense points, with about a quarter of the time at 14 points for
  each square metre, and slower on sparse ones.

**The ground that is found depends on what is in a chunk**, and the terrain
model with it. On three sets of real tiles, by files or squares against one
chunk, up to 1 % of its cells of 1 m moved by more than half a metre with
`classify_with_ptd`, 1 to 10 % with `classify_with_csf`, here and in lasR,
whose cloth starts at the lowest point that a chunk reads, and hardly any with
the ground that the files came with. A larger `buffer` is no cure. Against that
delivered ground 5 to 9 % of the cells were more than half a metre off with the
first, and 10 to 23 % with the second.

So use the ground that the files came with where there is one, look at the model
before you use it, on slopes most of all, and do not compare models from runs
with other chunks.

### Terrain, heights and trees in one run

From files whose ground is classified this makes the terrain model, the canopy
height model, the tops of the trees and a crown around each, and keeps the
points with their heights above the ground:

```json
{
  "processing": {"ncores": 4},
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader", "filter": "Classification != 7"},
    {"algoname": "triangulate", "uid": "ground", "max_edge": 0,
     "use_attribute": "Z", "filter": "Classification %in% 2 9"},
    {"algoname": "rasterize", "uid": "terrain", "connect": "ground", "res": 1,
     "output": "dtm.tif"},
    {"algoname": "transform_with", "connect": "terrain"},
    {"algoname": "rasterize", "uid": "canopy", "res": 1, "method": "max",
     "output": "chm.tif"},
    {"algoname": "local_maximum", "uid": "trees", "connect": "canopy", "ws": 5,
     "min_height": 3, "output": "trees.geojson"},
    {"algoname": "region_growing", "connect1": "canopy", "connect2": "trees",
     "max_cr": 10, "output": "crowns.tif"},
    {"algoname": "write_las", "output": "heights.laz"}
  ]
}
```

- Choose the `res` of the canopy as [above](#from-points-to-a-terrain-model): a
  hole in it can hide a tree, and makes false tops beside it.
- `ws` and `max_cr` are the size of the crowns that you expect. Make `ws` at
  least three times the `res`, or a cell is not compared with those at its
  corners, and one tree has several tops: on a file with a `res` of 2 a `ws` of
  5 found 2,059, and one of 6 found 1,228.
- `trees.geojson` has a point for each top, whose Z is the height of the tree,
  with the number of the tree in the attribute `id`. The numbers start at 0.
- `crowns.tif` is a raster whose cells hold the number of their tree. For
  polygons, `gdal_polygonize.py crowns.tif crowns.geojson`, a program of GDAL,
  makes one or more of each crown.

### Points that know their tree

With `heights.laz` and `crowns.tif` of the recipe before, a second run gives
each point above 2 m the number of its tree, in a new attribute:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "heights.laz"},
    {"algoname": "reader", "filter": "Z >= 2"},
    {"algoname": "add_attribute", "name": "tree", "data_type": "int",
     "description": "Number of the tree"},
    {"algoname": "load_raster", "uid": "crowns", "file": "crowns.tif"},
    {"algoname": "transform_with", "connect": "crowns", "operator": "=",
     "bilinear": false, "store_in_attribute": "tree"},
    {"algoname": "write_las", "output": "labelled.laz"}
  ]
}
```

- Two runs are needed when there are several chunks, since the numbers of the
  trees are known at the end of the first. In one chunk `transform_with` can
  `connect` to the `region_growing` itself.
- The filter of the reader leaves out the ground and the low plants, which would
  get the number of the nearest tree. They are not in `labelled.laz`.

### Cut out plots

One LAZ file for each disc, named by its centre:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader", "xcenter": [1050, 1150], "ycenter": [2050, 2050],
     "radius": [25, 25]},
    {"algoname": "write_las", "output": "plots/{XCENTER}_{YCENTER}.laz"}
  ]
}
```

gives

```json
[{"write_las": ["plots/1050_2050.laz", "plots/1150_2050.laz"]}]
```

A disc across the edge of two tiles has the points of both. Files on which many
queries are run are read more quickly with an index: [`write_lax`](#write_lax).

### Clean points as one COPC file

Noise is found and deleted, with the noise that the files had already, class 7,
and the rest goes to one file that a viewer can show at once:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "classify_with_sor", "k": 8, "m": 6},
    {"algoname": "filter", "filter": "Classification %in% 7 18"},
    {"algoname": "write_las", "output": "clean.copc.laz"}
  ]
}
```

### The trees of each tile in a file of its own

A `*` in the name of an output stands for the name of the chunk, here of the
file. The source is a virtual point cloud, which lists the tiles:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles.vpc"},
    {"algoname": "reader"},
    {"algoname": "local_maximum", "ws": 15, "output": "tops/*.fgb"}
  ]
}
```

gives

```json
[{"local_maximum": ["tops/west.fgb", "tops/east.fgb"]}]
```

A tree at the edge of a tile is in one of the files, and no tree is in two.

### An index of the tiles

One rectangle for each file, to be shown on a map. No point is read, so that it
takes a moment for thousands of files:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "hulls", "output": "index.fgb"}
  ]
}
```

### Plots that have nothing to do with each other

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/",
     "independent_files": true},
    {"algoname": "reader"},
    {"algoname": "rasterize", "res": 10, "method": ["max", "z_mean"],
     "output": "alone/*.tif"}
  ]
}
```

gives each file its raster, as if it were the only one: see
[Each file by itself](#each-file-by-itself).

```json
[{"rasterize": ["alone/east.tif", "alone/west.tif"]}]
```

### Data on a server

An Entwine dataset (EPT), of which `-depth 1` reads the coarse levels alone, for
a first look:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest-ept/ept.json"},
    {"algoname": "reader", "filter": "-depth 1"},
    {"algoname": "rasterize", "res": 5, "method": "max", "output": "look.tif"}
  ]
}
```

Here it lies on this machine. On a server only the address is another, as in
this one, which needs a bucket of yours to run. It reads one square of a large
COPC file and fetches only the parts that hold it:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "s3://bucket/survey.copc.laz"},
    {"algoname": "reader", "xmin": 500000, "ymin": 4400000, "xmax": 500100,
     "ymax": 4400100},
    {"algoname": "write_las", "output": "square.laz"}
  ]
}
```

## The file

The file is one JSON object with these members:

| Key | Holds |
|---|---|
| `pipeline` | The array of stages, run in this order for each chunk of the points |
| `processing` | [Options of the run](#processing); may be absent |

Other members at the top are ignored, so that `"_comment": "…"` is a place for
notes.

A stage is an object with its name in `algoname`, and beside the keys of its own
these, all optional:

| Key | Holds |
|---|---|
| `uid` | A name for the stage, by which later stages refer to it in `connect`. Without it a stage is called `stage-<n>` by its place, with `build_catalog` as `stage-1` |
| `filter` | The points that the stage works on, a string or an array of strings: see [Filters](#filters) |
| `output` | The file that the stage writes |

- The first stage is `build_catalog`, which gives the sources. A pipeline has
  exactly one `reader`, and the stages that need points come after it.
- `connect` is the `uid` of an earlier stage whose product a stage uses, such as
  the matrix of a `load_matrix`, the triangles of a `triangulate`, the trees of
  a `local_maximum` or a `multichm`, the crowns of a `region_growing` or a
  `random_walker`, or the raster of a `rasterize`, a `spikefree`, a `focal`, a
  `pit_fill` or a `load_raster`.
- A list of one element may be written as the element alone: `"files": "a.las"`.
  Only `names`, `keep` and `noprocess` must be arrays.
- Whole numbers may be written `4` or `4.0`.
- A key that a stage does not have gives a warning, so that a typing error is
  seen. So do most keys that have no effect where they are; the sections below
  name the others. A value that makes no sense is an error, before anything is
  read.

## The sources

`build_catalog` is the first stage. It names the sources and says how they are
cut.

| Key | Default | Meaning |
|---|---|---|
| `files` | required | The sources, an array of paths or URLs |
| `chunk` | 0 | The side of square chunks, in the units of the coordinates; 0 makes a chunk of each source |
| `buffer` | 0 | The width around a chunk from which points of the neighbours are read too |
| `noprocess` | none | An array of booleans, one for each source: `true` for one that only gives the buffer of others |
| `independent_files` | `false` | Each file alone, without buffer or neighbours. Excludes `chunk`, `buffer` and queries |

A source is one of these:

- a `.las` or `.laz` file, COPC files (`.copc.laz`) included;
- a directory, whose `.las` and `.laz` files are read, not those of its
  subdirectories;
- a `.vpc` file, a virtual point cloud, which must be the only source;
- the `ept.json` of an Entwine dataset (EPT).

Files, directories and datasets go together. The points of a chunk take their scale
and their attributes from the first source that gives it points. By file, the chunk of
a dataset is named `ept`: with several of them, name the files of `*` outputs by another
tag, or cut the run by `chunk`.

A path is relative to the directory in which `lasrust` is started. All but a
directory may be on a server: `https://…`, `http://…`, or `s3://bucket/key`,
with the credentials, the region and the endpoint that the usual `AWS_…`
variables and files give. Of COPC and EPT, and of LAZ files where that is worth
it, only the parts that a chunk needs are fetched.

Profiles that take a role or use single sign-on, and web identity tokens, are
not supported. The AWS command line gives keys for a profile that it can use
itself, which `lasrust` then reads from the environment until they expire:

```sh
eval "$(aws configure export-credentials --profile NAME --format env)"
```

An output is a file of this machine: to have it on S3, copy it there after the
run. A proxy must allow a tunnel (`CONNECT`) also for `http://…`, to port 80;
where it does not, use the `https://…` form of the URL.

A source that is missing or damaged ends the run before it starts. The CRS of
the run is that of the first source; a warning names one that differs.
Coordinates stay as they are, unless a [`transform_crs`](#transform_crs) takes
them to another CRS.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": ["tiles/west.las", "tiles/east.las"],
     "buffer": 10, "noprocess": [false, true]},
    {"algoname": "reader"},
    {"algoname": "summarise"}
  ]
}
```

Without a `build_catalog`, `files`, `buffer` and `independent_files` may stand
in `processing`, but not `chunk`.

## Chunks and the buffer

The points are processed in chunks, several at once. A chunk is, in this order:

- one query of the [reader](#reader), a disc or a rectangle, when it has any;
- one square of `chunk` units, when that is not 0; squares without a source are
  left out. Their corners lie on whole multiples of `chunk`, so that even a very
  large one can cut data that lie on both sides of a multiple, such as 0;
- one source, which is what most data want.

Between squares, and between sources, each point belongs to exactly one chunk,
also on an edge that two share. Queries that touch or overlap can share points,
which then count in each of them.

### What differs with the chunks

**The buffer** is what a stage sees beyond the edge of its chunk. Its points are
read for the stages that look at neighbours, and are never counted or written
unless asked for. A stage that needs more buffer than `buffer` gets it by
itself; `lasrust plan` and the `log_file` say how much is read. So `buffer` is for
`write_las` with `keep_buffer`, and for when a warning asks for a larger one.

With it most stages give the same whatever the chunks are. These do not:

| Stage | What differs | What helps |
|---|---|---|
| `classify_with_csf` | Each chunk has a cloth of its own. The classes can differ much: on 120 m of a hilly tile, with a `cloth_resolution` of 1, squares of 40 m gave 94,930 points of ground in place of 182,118 | No `chunk`, so that each file is a chunk, but for [very large ones](#very-large-copc-files-and-ept-datasets) |
| `classify_with_ptd`, `classify_with_sor` | Classes, since each chunk is judged by itself | The same |
| `triangulate`, and what is made of it: rasters, heights, outlines | Triangles in gaps that are wider than the buffer. A warning counts the cells or points | A `buffer` wider than the gaps, or a `max_edge` below it, which leaves few |
| `transform_with` a raster | Points far from a cell with data. A warning counts them | A `buffer` wider than the gaps in the points and in the raster |
| `svd`, `neighborhood_metrics` | Neighbours that lie beyond the buffer. A warning counts them | A larger `buffer`; the warning names one when it can |
| `spikefree`, `region_growing` | A few cells near the edges | A larger `buffer`; a `max_cr` that is not below the size of the crowns |
| `random_walker` | A few cells, since each chunk has its own range of heights | No `chunk` |
| `multichm` | A few trees near the edges; more with the rules by depth, which go by the returns of each chunk | A larger `buffer`; no `chunk` with these rules |
| `sampling_poisson` | A few points near the edges, many with a `shuffle_size` of 0 | A random order |
| Rasters with [a file for each chunk](#rasterize) | Points on an edge can count in two files, or in none | One file |

### Very large COPC files and EPT datasets

They are cut further, along the octree in which they hold their points, when
`chunk` is 0 and no stage gives something for each chunk. The result is the
same, but for the three stages that classify in the table, `spikefree`, `random_walker` and
`multichm` with rules by depth, which
a warning then names: give a `chunk`, and nothing is cut. `sampling_poisson` can
keep a few other points at the new edges.

### Each file by itself

With `independent_files` each file gives what it gives alone, whatever other
files are in the run. There is no buffer, and results have seams along the edges
of the files. It is for files that have nothing to do with each other, such as
plots. A file that has neighbours is better run with them. Then:

- A COPC or EPT source of more than 8 million points can be cut into pieces,
  which read the points of their own file around them: the cuts leave no seams.
- In one raster for the run, `rasterize` puts a point on the south or east edge
  of a file, where that is a line between cells, into the cell beyond. What
  `focal`, `pit_fill` and `region_growing` make takes it in the last row or
  column of the file.
- A raster from `load_raster` is no neighbour, and goes on beside a file: the
  stages that take it see its cells beyond the edge, where lasR cuts it off. A
  crown at its edge whose top lies in the next file then has a number that no
  tree has, and in one raster for the run such a tree has two numbers.

### Units

A length, such as `res`, `radius`, `chunk` or `buffer`, is in the units of the
coordinates: metres, or feet where the CRS is in feet. A height is in the units
of `Z`. A default is a number like any other: a `res` of 5 is 5 feet there. Only
the lengths that this reference gives in metres are converted: the buffers that
stages read by themselves, the default of the `buffer_size` of
[`classify_with_ptd`](#classify_with_ptd), and the squares of [`sort`](#sort).

Points in degrees, longitude and latitude, are refused by `classify_with_csf`
and `classify_with_ptd`, and make no sense for most other stages: project them
first, with another program.

### Chunks, threads and memory

As many chunks are worked on at once as there are threads and
[memory](#running-a-pipeline) for. A chunk that does not fit runs alone, with a
warning: a `chunk` makes smaller ones.

Most stages share out the points of one chunk among all threads. `triangulate`,
`spikefree` and `classify_with_ptd` sort them on all threads, but join them to
triangles on one, which is most of their work. More threads help there with more
chunks: for one large file set `chunk`, for example so that there are as many
squares as threads or a few more.

## Processing

Every key of `processing` is optional.

| Key | Default | Meaning |
|---|---|---|
| `ncores` | 1 | The number of threads; 0 is all that the machine has. `--threads` goes before it |
| `strategy` | `concurrent-points` | How lasR shares out its threads. Here only the number counts: `sequential` is one thread, `nested` the product of the two numbers of `ncores`, `concurrent-points` and `concurrent-files` the first |
| `progress` | `true` | Shows the progress on standard error |
| `verbose` | `false` | Accepted, since lasR writes it, and without effect |
| `progress_file` | none | A file that holds the percentage done, rewritten as the run goes on; 100 once all files are there |
| `log_file` | none | A file with the options of the run and a line for each chunk |
| `profile_file` | none | A file with the times of each stage for each chunk |
| `checkpoint` | none | A file that says which chunks are done, so that the run can [go on after a stop](#going-on-after-a-stop) |
| `resume` | `false` | Goes on with the `checkpoint` that is there |
| `files`, `buffer`, `independent_files` | none | Those of `build_catalog`, for a pipeline without one |

```json
{
  "processing": {"ncores": 0, "progress": false, "log_file": "run.log"},
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 50},
    {"algoname": "reader"},
    {"algoname": "summarise"}
  ]
}
```

The number of threads changes how long a run takes and never what it gives.

## Filters

`filter` is a condition or an array of conditions, of which a point must meet
all. A stage works on the points that meet them and leaves the others as they
are. Three stages differ: the `reader` drops the points that do not meet them,
`filter_grid` deletes them, and the stage `filter` deletes those that do.

A condition is an attribute, an operator and its values:

| Condition | A point meets it when |
|---|---|
| `Z == 5`, `Z != 5`, `Z > 5`, `Z >= 5`, `Z < 5`, `Z <= 5` | its value compares so |
| `Classification %in% 2 9` | its value is one of these |
| `Classification %out% 7 18` | its value is none of these |
| `Z %between% 2 10` | 2 ≤ Z < 10 |
| `Z %outside% 2 10` | Z < 2 or Z > 10 |

- The attributes are `X`, `Y`, `Z`, `Intensity`, `ReturnNumber`,
  `NumberOfReturns`, `Classification`, `UserData`, `PointSourceID`, `ScanAngle`,
  `gpstime`, `ScannerChannel`, `R`, `G`, `B`, `NIR`, the flags `Synthetic`,
  `Keypoint`, `Withheld`, `Overlap`, `EdgeOfFlightline` and `ScanDirectionFlag`,
  and the extra bytes of the file by their names. Short names such as `i`, `r`,
  `n` and `c` work too: they are listed in [appendix
  A](spec.md#appendix-a-attribute-aliases) of the specification.
- `|ScanAngle| < 15` compares the absolute value.
- One condition holds one comparison: write `["Z >= 2", "Z < 10"]`, not
  `"2 <= Z < 10"`.
- An attribute that the points do not have counts as 0, with a warning.
- There is no "or" between conditions, but `%in%` for several values of one
  attribute.

On the `reader` alone, a string that starts with `-` holds flags in the manner
of LAStools, and `head n` keeps the first `n` points of each chunk:

| Flag | Keeps |
|---|---|
| `-keep_first` | return number 1, or 0 |
| `-keep_last` | a return number that is the number of returns, or above it |
| `-keep_single` | points of pulses with one return |
| `-keep_class 2 9` | these classes, each from 0 to 31 |
| `-drop_class 7` | all but these classes, those above 31 too |
| `-keep_return 1 2` | these return numbers, each from 0 to 15 |
| `-drop_return 1` | all but these return numbers |
| `-keep_z 2 10` | 2 ≤ Z < 10 |
| `-drop_z_below 2` | Z ≥ 2 |
| `-drop_z_above 10` | Z < 10: a point at 10 is dropped |
| `-keep_intensity 10 200` | 10 ≤ intensity ≤ 200 |
| `-keep_intensity_above 100` | intensity > 100 |
| `-keep_scan_angle -15 15` | -15 ≤ scan angle ≤ 15, in degrees; the two in either order |
| `-keep_point_source 12 14` | points of these sources, by `PointSourceID` |
| `-drop_point_source 12` | all but those of these sources |
| `-drop_withheld`, `-drop_overlap` | points without the flag |
| `-keep_every_nth 10` | the records 10, 20, 30 and so on of a source, counted from 1 |
| `-depth 3` | of a COPC file or an EPT dataset, the levels 0 to 3 of its octree, 3 included: a thinned cloud that is quick to read |

Other flags are errors, `-drop_duplicates` among them, which the
`drop_duplicates()` of lasR writes.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader", "filter": ["-depth 1", "Z %between% 200 210"]},
    {"algoname": "summarise", "filter": "Classification %in% 2 9"}
  ]
}
```

## Metrics

A metric is `<attribute>_<function>`, such as `z_mean` or `Intensity_p95`;
without an attribute it is of `Z`. The attribute may be a short name or `|…|`,
as in a filter.

| Function | Gives |
|---|---|
| `max`, `min`, `mean`, `median`, `sum`, `count`, `mode` | as they say; of equally frequent values `mode` is the least |
| `sd`, `cv` | the standard deviation, and it divided by the mean |
| `p95` | the 95th percentile; any number from 0 to 100 |
| `above2` | the share of the values above 2, from 0 to 1; any number |
| `skew`, `kurt` | skewness and kurtosis |

A metric that has no value, such as the `sd` of one point, is -9999; one of a
chunk without points is `null`.

## Names of the outputs

The `output` of a stage is a path, relative to the directory in which `lasrust` is
started like those of the sources. The extension gives the format. One of these
in the name makes a file for each chunk; without them one file is made for the
run:

| In the name | Becomes |
|---|---|
| `*` or `{CHUNKNAME}` | The name of the chunk: that of its file, such as `west`; for squares and queries with the number of the chunk behind it, such as `west_3` |
| `{XMIN}`, `{YMIN}`, `{XMAX}`, `{YMAX}` | A side of the chunk, rounded |
| `{XCENTER}`, `{YCENTER}` | Its centre, rounded |

- Directories that are not there are made.
- A file that is there is replaced once the new one is complete. A run that
  fails leaves the old one.
- An output that is also a source is an error, before anything is read.
- An output is a file of this machine, not of a server.

## The stages

By the alphabet, behind the reader; [What do you want?](#what-do-you-want) finds
them by what they are for. Unless the section says otherwise:

- the `reader` comes before the stage;
- lengths are in the units of the coordinates, heights in those of `Z`:
  [Units](#units);
- the buffer that a stage reads "by itself" need not be asked for, and the
  result is the same whatever the chunks are, but for the stages that
  [this table](#what-differs-with-the-chunks) names;
- `filter` holds [conditions](#filters), and `connect` the `uid` of a stage
  before it.

### `reader`

Reads the points, all of them or those of the queries. `reader_las` is its old
name.

| Key | Default | Meaning |
|---|---|---|
| `xcenter`, `ycenter`, `radius` | none | Discs: three arrays of one length |
| `xmin`, `ymin`, `xmax`, `ymax` | none | Rectangles: four arrays of one length |
| `aoi` | none | An area: a `POLYGON` or a `MULTIPOLYGON` as WKT, in the coordinates of the points |
| `filter` | none | The points to keep: conditions, flags and `head n` |

Each query is a chunk of its own, the discs first. Queries exclude `chunk` and
`independent_files`. One that lies outside all sources gives a warning and no
chunk.

With an `aoi` the run has the points in its polygons, without those in their
holes, and the buffer goes around them. Each polygon is a chunk, of its box, and
`chunk` cuts large ones. Rectangles in the same reader cut out of the area; discs
cannot be combined with it. Where two polygons overlap no point is taken, so
merge them first.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader", "aoi":
     "POLYGON ((500005 4400005, 500040 4400005, 500020 4400030, 500005 4400005))"},
    {"algoname": "rasterize", "res": 1, "method": ["max"], "output": "area.tif"}
  ]
}
```

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader", "xcenter": [500025, 500035],
     "ycenter": [4400010, 4400020], "radius": [5, 5], "filter": "-keep_first"},
    {"algoname": "summarise", "metrics": ["count"]}
  ]
}
```

Unlike lasR: flags work for every kind of source, and those that are not in the
table above are errors; a reader may hold discs and rectangles together.

### `add_attribute`

Adds an attribute, stored as extra bytes in LAS files, with the value 0.

| Key | Default | Meaning |
|---|---|---|
| `name` | required | Its name |
| `data_type` | required | `uchar`, `char`, `ushort`, `short`, `uint`, `int`, `uint64`, `int64`, `float` or `double` |
| `description` | required | A text of at most 32 bytes in a LAS file |
| `scale`, `offset` | 1, 0 | A value is stored as (value - `offset`) / `scale`, rounded for the types of whole numbers |

The name may not be that of an attribute of LAS or a short name of one, nor
that of an attribute that is there with another type.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "add_attribute", "name": "height", "data_type": "int",
     "description": "Height above ground", "scale": 0.01, "offset": 0},
    {"algoname": "edit_attribute", "attribute": "height", "value": 1.25},
    {"algoname": "summarise", "metrics": ["height_mean"]}
  ]
}
```

### `add_rgb`

Adds the colours `R`, `G` and `B`, with the value 0, where they are not there.
It has no keys.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "add_rgb"},
    {"algoname": "edit_attribute", "attribute": "R", "value": 65535,
     "filter": "Z > 110"},
    {"algoname": "summarise", "metrics": ["R_max", "G_max"]}
  ]
}
```

Unlike lasR: values that are set later are kept.

### `callback`

Gives the points of each chunk to the program that runs the pipeline, as they are after the
stages before it. It is for Python, where a function gets them as arrays of NumPy:
[The points in Python](python.md#the-points-in-python). Other programs take them through
the [C interface](c-interface.md). `lasrust run` refuses it, since nobody is there to take
the points; `lasrust plan` plans it.

| Key | Default | Meaning |
|---|---|---|
| `expose` | `"xyz"` | The attributes, by the letters below, or as a list of names |
| `drop_buffer` | `false` | Without the points of the buffer |

The letters are `x`, `y`, `z`, `i` for the intensity, `t` for the GPS time, `r` and `n` for
the number of the return and that of all returns, `c` for the class, `a` for the scan angle,
`u` for the user data, `p` for the point source ID, `e` and `d` for the edge of the flight
line and the scan direction, `s`, `k`, `w` and `o` for the flags synthetic, key-point,
withheld and overlap, `R`, `G`, `B` and `N` for the colours and the near infrared, `C` for
the scanner channel, `1` to `9` for the first extra attributes, `E` for all of these, and `*`
for all attributes. One that the points do not have is left out.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "callback", "expose": "xyzt", "drop_buffer": true}
  ]
}
```

It needs all points of a chunk at once. It does not go with a `checkpoint`.

Unlike lasR: the points cannot be changed.

### `classify_with_csf`

Gives a class to the ground points. It is the cloth simulation filter (CSF): the
points are turned upside down, a cloth falls on them, and those near the cloth
are ground.

| Key | Default | Meaning |
|---|---|---|
| `class_threshold` | 0.5 | How near to the cloth a point must be, in height |
| `cloth_resolution` | 0.5 | The distance between the threads of the cloth; a larger one is quicker and coarser |
| `rigidness` | 1 | How stiff the cloth is, from 0; steep ground needs a soft one |
| `iterations` | 500 | The most steps that it falls |
| `time_step` | 0.65 | The time of a step |
| `slope_smooth` | `false` | Lays the cloth on steep slopes that it did not reach |
| `class` | 2 | The class that it gives, 0 to 255 |
| `filter` | none | The points that the cloth sees and that can get the class |

It needs points with a classification. Points that have `class` already are set
to 0 first, and those of class 9, water, keep it. It reads a buffer of 5 times
`cloth_resolution` by itself.

Every chunk has a cloth of its own, which starts at its lowest point, so that
classes differ when the chunks are others, as in lasR. How much depends on the
cloth and the ground, and no warning tells it. On 120 m of a hilly tile, squares
of 40 m gave 246,685 points of ground in place of 250,094 with a
`cloth_resolution` of 0.5, but 94,930 in place of 182,118 with 1. Try the size
of the chunks on a piece of the data first.

Leave noise far below the ground out by the filter, after a stage for noise has
found it: one such point holds the cloth up around it, and a few can leave next
to no ground, however many the steps.

Two warnings say that ground is missing, each with what helps:

- the cloth still fell when its `iterations` were used up: give more. On steep
  ground with few `iterations` a cloth can be held up without this warning;
- the cloth ended at its first step, since `time_step` is below about 0.4: give
  a larger one. More `iterations` do not help.

Points in degrees are refused: project them first.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "classify_with_csf", "cloth_resolution": 1,
     "filter": "Classification != 7"},
    {"algoname": "summarise", "filter": "Classification == 2"}
  ]
}
```

Unlike lasR: the classes do not depend on the number of threads.

### `classify_with_ipf`

Gives a class to isolated points: those with at most `n` others nearer than
`radius`. It is the isolated point filter of lasR, for noise.

| Key | Default | Meaning |
|---|---|---|
| `radius` | 1 | How far it looks, in the units of the coordinates |
| `n` | 0 | The most neighbours of an isolated point |
| `class` | 18 | The class that it gives, 0 to 255 |
| `filter` | none | The points that count as neighbours and that can get the class |

It needs points with a classification. It reads a buffer of `radius` by itself.
A later stage can leave the points out by their class.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "classify_with_ipf", "radius": 1, "n": 2},
    {"algoname": "summarise", "filter": "Classification != 18"}
  ]
}
```

Unlike lasR: `radius` is the distance. lasR looks only as far as its square
root, so that a pipeline written for lasR with 4 finds the same points here with
2; for any other radius than 1 a warning says so.

### `classify_with_ivf`

Gives a class to isolated points: those of a voxel, a box in space, when the 26
voxels around it hold fewer than `n` points together. It is the isolated voxel
filter of lasR, for noise.

| Key | Default | Meaning |
|---|---|---|
| `res` | 5 | The side of the voxels |
| `res_x`, `res_y`, `res_z` | the value of `res` | The side along one axis |
| `n` | 6 | The least number of points around that keeps a voxel |
| `class` | 18 | The class that it gives, 0 to 255 |
| `filter` | none | The points that are counted and that can get the class |

It needs points with a classification. The points of the voxel itself do not
count, so that a dense group far from everything else is isolated too. It reads
a buffer of twice the larger of `res_x` and `res_y` by itself, a little more for
the queries of a reader. A later stage can leave the points out by their class.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "classify_with_ivf", "res": 4, "n": 10},
    {"algoname": "summarise", "filter": "Classification != 18"}
  ]
}
```

Unlike lasR: the result does not depend on the chunks. `force_map` is read and
changes nothing.

### `classify_with_ptd`

Gives a class to the ground points. It is the progressive densification of a
triangulation (PTD): the lowest points of large cells make a first surface, and
points near it are added until none is left. Added points that stand out from
those around them become noise, class 7.

| Key | Default | Meaning |
|---|---|---|
| `distance` | 1 | How far from the plane of its triangle a point may lie to be added |
| `angle` | 30 | The largest angle, 0 to 90 degrees, between that plane and the lines from the point to the corners |
| `res` | 50 | The side of the cells whose lowest points come first; larger than the largest building |
| `spacing` | 0.25 | Only the lowest point of each cell of this side is looked at, and triangles smaller than it are left |
| `max_iter` | 50 | The most passes over the points |
| `buffer_size` | 30 m in any unit | How far the surface goes on beyond the points of the chunk, level at the edge |
| `class` | 2 | The class that it gives to the ground, 0 to 255 |
| `filter` | none | The points that it looks at and that can get a class |

It needs points with a classification. Points that have `class` already are
set to 1 first. Points of class 9, water, can become ground like others: leave
them out by the filter to keep them. It reads a buffer of 30 m by itself,
converted by the CRS. Points in degrees are refused: project them first.

Leave noise below the ground out first, by the filter or with a stage for noise.
Every chunk has a triangulation of its own, so that a few classes differ when
the chunks are others, about 1 in 400 on a hilly test file in chunks of 100 m;
lasR does the same. Which ground points become noise is partly chance. That
moves a surface through the ground by some centimetres.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "classify_with_ptd", "distance": 2, "res": 10,
     "filter": "Classification != 7"},
    {"algoname": "summarise", "filter": "Classification == 2"}
  ]
}
```

Unlike lasR: the classes do not depend on the number of threads, points that the
filter leaves out keep their class, and a point is noise from 0.75 m on also
where heights are in feet, where lasR takes 0.75 feet.

### `classify_with_sor`

Gives a class to statistical outliers: the points whose mean distance to their
`k` nearest neighbours is more than `m` standard deviations above the mean of
all points of the chunk.

| Key | Default | Meaning |
|---|---|---|
| `k` | 10 | The number of neighbours, 2 or more |
| `m` | 3 | The number of standard deviations |
| `class` | 18 | The class that it gives, 0 to 255 |
| `filter` | none | The points that count as neighbours and that can get the class |

It needs points with a classification. It reads a buffer of 10 m by itself. The
mean and the deviation are those of a chunk with its buffer, so that other
chunks can give points near the limit another class.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "classify_with_sor", "k": 8, "m": 6},
    {"algoname": "summarise", "filter": "Classification != 18"}
  ]
}
```

Unlike lasR: an `m` with a fraction is not cut to a whole number.

### `edit_attribute`

Sets an attribute to one value, for the points that meet the filter or for all.

| Key | Default | Meaning |
|---|---|---|
| `attribute` | required | Its full name, such as `Intensity`: a short one, such as `i`, is refused. Not `X`, `Y` or `Z` |
| `value` | 0 | The value, rounded and limited to what the type of the attribute holds |
| `filter` | none | The points to change |

The attribute must be there. A flag, such as `Withheld`, is set by a value
other than 0 and cleared by 0.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "edit_attribute", "attribute": "Classification", "value": 7,
     "filter": ["Z > 215", "NumberOfReturns == 1"]},
    {"algoname": "summarise"}
  ]
}
```

Unlike lasR: a value with a fraction is not cut to a whole number.

### `filter`

Deletes the points that meet its filter; without one it deletes every point. It
is the `delete_points()` of lasR, and has no keys but `filter`.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "filter", "filter": "Z < 105"},
    {"algoname": "summarise", "metrics": ["z_min"]}
  ]
}
```

What is not to be read at all is better left out by the filter of the reader.

### `filter_grid`

Keeps the highest or the lowest point of each cell and deletes the others.

| Key | Default | Meaning |
|---|---|---|
| `res` | required | The side of the cells, in the units of the coordinates |
| `operator` | `max` | `max` keeps the highest point, `min` the lowest |
| `filter` | none | The points among which it chooses; those that do not match are deleted too |

The cells lie on whole multiples of `res`. Of several points at the same height
the first stays, in the order of the files. It reads a buffer of `res` by
itself, a little more for the queries of a reader.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles"},
    {"algoname": "reader"},
    {"algoname": "filter_grid", "res": 10, "operator": "min"},
    {"algoname": "write_las", "output": "lowest.laz"}
  ]
}
```

Unlike lasR: the result does not depend on the chunks, and an `operator` that is
neither of the two is an error. The default is that of lasR's pipelines; its R
function writes `min` unless told otherwise.

### `focal`

Gives each cell of a raster a value made of those around it, such as their mean.
It fills cells that have no data when there is one with data near.

| Key | Default | Meaning |
|---|---|---|
| `connect` | required | The `uid` of the stage whose raster it takes |
| `size` | required | The diameter of the circle around the centre of a cell in which the centres of the others count, in the units of the coordinates. With 0 it is the cell alone |
| `fun` | `"mean"` | `mean`, `median`, `sum`, `min` or `max` |
| `output` | none | The file, named as that of [`rasterize`](#rasterize) |

It takes the raster of a `rasterize`, a `spikefree`, a `load_raster`, a
`pit_fill` or another `focal`, with all its bands, and needs no buffer to be
asked for. A cell without data does not count, nor does what lies beyond the
raster. Of a file that a `load_raster` reads, the cells must be square and lie
on multiples of their size, and the new raster has the cells where the sources
are.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "uid": "top", "res": 10, "method": "max"},
    {"algoname": "focal", "connect": "top", "size": 30, "fun": "median",
     "output": "smooth.tif"}
  ]
}
```

After a [`transform_with`](#transform_with) has moved the points by a matrix,
the raster covers the whole box around each chunk that was moved: beside a query
that was turned it goes on as far as the buffer. The same holds for `spikefree`
and `pit_fill`.

Unlike lasR: near the edge the cells beyond the raster of the run are never
used, and a small `size` is a circle too, where lasR gives the raster back
unchanged when the square root of twice the resolution is larger.

### `hulls`

Writes the outline of what each chunk covers, as polygons in a GeoJSON, a
FlatGeobuf or a GeoPackage file.

| Key | Default | Meaning |
|---|---|---|
| `connect` | none | The `uid` of an earlier [`triangulate`](#triangulate), whose triangles are outlined |
| `output` | none | A `.geojson`, `.fgb` or `.gpkg` file for the run, or [one for each chunk](#names-of-the-outputs) with a `*` in its name |

Without `connect` a chunk has its box, for a circle the box around it, and no
point is read for that. With `connect` it has the outline of its triangles, with
their parts and holes. Give `triangulate` a `max_edge`, or the outline is the
convex hull of the points.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "triangulate", "uid": "mesh", "max_edge": 15,
     "use_attribute": "Z"},
    {"algoname": "hulls", "connect": "mesh", "output": "hulls.geojson"}
  ]
}
```

GDAL opens the file, and with it QGIS, R and Python. A run in several chunks
gives one feature for each chunk with triangles: for one outline join them
there, or give the [reader](#reader) one rectangle around all points, which is
one chunk.

Each triangle belongs to one chunk, so that the polygons of neighbouring chunks
do not overlap, but meet along the sides of triangles and not at the edge of the
chunk. Where queries overlap it belongs to the first of them; a file for each
query has all triangles that the query has alone. A warning counts the triangles
that points outside the buffer could change, and the points at which triangles
can be missing, as at a lake that lies across the edge of a file and is wider
than the buffer: a `buffer` wider than the gaps in the points helps, but not
everywhere at the outer edge. Behind a matrix `hulls` needs a `connect`.

Unlike lasR: the polygons are valid, with a hole in the part that has it, and
leave out the triangles of the buffer; a chunk without a triangle has no
polygon.

### `info`

Prints a description of the source of each chunk to standard error: its extent,
its number of points, its CRS and its attributes. It has no keys and needs no
points: a pipeline of `info` and a reader alone reads only headers. What a
filter or a query leaves out does not change the text.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "info"}
  ]
}
```

Unlike lasR: the text goes to standard error, since standard output has the
result.

### `keep_attributes`

Removes all attributes but the coordinates and those that it names. It is
written `remove_attributes` by lasR, with the same key.

| Key | Default | Meaning |
|---|---|---|
| `keep` | required | An array of full names. A short one, such as `i`, keeps nothing |

A name that no source has nor a stage before it adds is told in a warning.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "keep_attributes",
     "keep": ["Intensity", "Classification", "ReturnNumber", "NumberOfReturns",
              "Withheld", "Synthetic"]},
    {"algoname": "summarise", "metrics": ["Intensity_mean"]}
  ]
}
```

### `keep_latest`

Where several flights overlap, keeps the points of the last one: of each cell the
points that are at most `window` older than its newest one. The others are
deleted. It is a stage of the fork
[devakellc/lasR](https://github.com/devakellc/lasR), not of lasR.

| Key | Default | Meaning |
|---|---|---|
| `res` | required | The side of the cells, in the units of the coordinates |
| `window` | 3600 | How much older than the newest of its cell a point can be, in the unit of `use_attribute`: seconds for `gpstime` |
| `use_attribute` | `"gpstime"` | The attribute that says which point is newer |
| `filter` | none | The points that are compared; those that do not match stay |

The cells lie on whole multiples of `res`, and the stage reads a buffer of `res`
by itself. A `window` is longer than one flight takes over a cell, its strips
side by side included, and shorter than the time between two flights.

Two files can only be compared when their times are: standard GPS time goes on,
while GPS week time begins at 0 each week. A warning says when several files have
the second. With `independent_files` no file sees another, and the stage is
refused.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles"},
    {"algoname": "reader"},
    {"algoname": "keep_latest", "res": 5, "window": 86400},
    {"algoname": "write_las", "output": "latest.laz"}
  ]
}
```

### `load_matrix`

Gives a matrix to a later [`transform_with`](#transform_with), which moves the
points by it.

| Key | Default | Meaning |
|---|---|---|
| `matrix` | required | Its 16 numbers, row after row; the last row is `0, 0, 0, 1` |
| `check` | `true` | Refuses a matrix that does more than turn and shift: one that scales, shears or mirrors |

It needs no points. Give it a `uid`, by which `transform_with` names it. The
example is under that stage. This one gives the matrix alone:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "load_matrix",
     "matrix": [1, 0, 0, 100, 0, 1, 0, 0, 0, 0, 1, -5, 0, 0, 0, 1]}
  ]
}
```

It is in the result as four rows, without the name of the stage:

```json
[[[1.0, 0.0, 0.0, 100.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, -5.0],
  [0.0, 0.0, 0.0, 1.0]]]
```

### `load_raster`

Gives one band of a raster file, such as a terrain model, to a later stage that
names it in `connect`: [`transform_with`](#transform_with),
[`local_maximum`](#local_maximum), `focal`, `pit_fill` or `write_cog`. When none
does, it only checks the file.

| Key | Default | Meaning |
|---|---|---|
| `file` | required | A GeoTIFF: a path or a URL, as for the [sources](#the-sources) |
| `band` | `1` | The band, counted from 1 |

It needs no points and writes nothing. The raster is not held whole: each chunk
reads the cells that its points need, so that it can be far larger than the
memory. The cells are taken where the file has them, which need not be on
multiples of their size. A cell without data stays one, and so is one that holds
NaN.

A file that does not meet the points, that has no such band, or that is turned
is an error before anything is read. Nothing is converted: when the file is
known to have another CRS than the points, a warning says so.

Damaged cells in a file are found for certain only with Deflate, which has
checksums.

The first of these pipelines makes a raster, and the second loads it:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "res": 10, "method": ["max", "min"],
     "output": "heights.tif"}
  ]
}
```

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 50},
    {"algoname": "reader"},
    {"algoname": "load_raster", "uid": "lowest", "file": "heights.tif",
     "band": 2},
    {"algoname": "focal", "connect": "lowest", "size": 30,
     "output": "smooth.tif"}
  ]
}
```

Unlike lasR: a cell that holds NaN is one without data, also when the file does
not say so.

### `local_maximum`

Finds the tops of trees: the points, or the cells of a raster, that are the
highest in a round window around them. They are written as points with X, Y and
Z, and later stages can take them.

| Key | Default | Meaning |
|---|---|---|
| `ws` | none | The diameter of the window, in the unit of the coordinates. Required without `ws_lut` |
| `min_height` | `2` | Nothing lower is a top, in the unit of Z or of `use_attribute` |
| `ws_lut` | none | Windows that depend on the height: those at the heights `ws_lut_min`, `ws_lut_min` + `ws_lut_step` and so on. Between two of them the window is interpolated; below and above the table the first and the last hold. It wins over `ws` |
| `ws_lut_min` | `0` | The height of the first window of the table |
| `ws_lut_step` | `0.5` | How far apart the heights of the table are |
| `use_attribute` | `"Z"` | The attribute whose highest values are the tops |
| `record_attributes` | `false` | Whether the tops are written with the `Intensity`, `gpstime`, `ReturnNumber`, `Classification` and `ScanAngle` of their points, those that the points have, and with `use_attribute` |
| `store_in_attribute` | none | An attribute that the points have, which gets 1 at a top and 0 at all other points |
| `filter` | none | The points looked at: the others are no tops and hide none |
| `output` | none | The file of the tops, `.geojson`, `.fgb` (FlatGeobuf) or `.gpkg` (GeoPackage); with a `*` [one for each chunk](#names-of-the-outputs) |
| `connect` | none | The `uid` of a stage that gives a raster, whose first band is looked at instead of the points |

Of several points of the same height in one window the first is the top, in the
order of the sources and of the points in them. The attribute `id` of a top in
the file is its number, from 0: by chunk, and in a chunk in the order of the
points, or of the cells row by row from the north. It is `id_2` when an
attribute of that name is recorded. In a `.geojson` file the number is the `id`
of the feature itself too. In a `.gpkg` file it is that alone, the `fid`:
`geopandas.read_file("tops.gpkg", fid_as_index=True)` has the trees by their
numbers.

It needs a buffer of half the largest window, and with `connect` a cell and the
buffer of the raster more, which the run adds. So a tree at the edge of a chunk
is found once, and tops do not depend on the chunks, unless sources with
different scales are read together: then points of nearly the same height can
come out otherwise.

A run finds the tops of the regions of its chunks. So of the raster of a file,
which can have cells where no source is, it finds those between the sources only
where a chunk lies over them: run one chunk, with a `chunk` larger than the
whole area, or a query over all of it.

With `connect` there are no points to filter or to record: `filter`,
`record_attributes`, `store_in_attribute` and another `use_attribute` than `Z`
are errors. `min_height` leaves out the low cells.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "local_maximum", "ws": 5, "min_height": 3,
     "record_attributes": true, "output": "tops.geojson"}
  ]
}
```

The tops of a raster, with wider windows for higher trees, 3 m at a height of 5
and 6 m at 25 and above:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "uid": "chm", "res": 1, "method": ["max"]},
    {"algoname": "local_maximum", "connect": "chm", "ws_lut": [3, 6],
     "ws_lut_min": 5, "ws_lut_step": 20, "output": "trees.geojson"}
  ]
}
```

Unlike lasR: which of several points of the same height is the top does not
depend on threads or chunks, so there can be fewer tops than lasR finds on flat
crowns; a tree at the edge of a chunk is written once; the recorded `gpstime`,
`Classification` and `ScanAngle` are those of the point, where lasR writes 0;
the attribute `id` is there, where lasR has the number of a feature alone;
and `filter` with `connect` is an error, where lasR filters the cells by X, Y
and Z.

### `multichm`

Finds the tops of trees in the layers of a canopy, so that trees under the crowns
of higher ones are found too, where [`local_maximum`](#local_maximum) finds only
what is highest. Each layer is a raster of heights; the points near its surface
are taken away, and the next layer is that of the points below. It is a stage of
the fork [devakellc/lasR](https://github.com/devakellc/lasR), not of lasR, after
Eysn and others (2015).

| Key | Default | Meaning |
|---|---|---|
| `ws` | none | The diameter of the window in which a top is the highest cell. Required without `ws_lut` |
| `ws_lut` | none | Windows that depend on the height, as for [`local_maximum`](#local_maximum) |
| `ws_lut_min`, `ws_lut_step` | `0`, `0.5` | The height of the first window of the table, and how far apart the heights are |
| `res` | 1 | The side of the cells |
| `min_height` | 2 | Nothing lower is a top |
| `layer_thickness` | 0.5 | How far below the height of its cell a point is still of the layer, and goes with it |
| `dist_2d` | 3 | No tree has a higher one nearer than this in X and Y, |
| `dist_3d` | 5 | nor nearer than this in space |
| `use_max` | `false` | Whether the height of a cell is that of its highest point, and not the 95th percentile |
| `depth_max` | 0 | In a closed stand, the largest depth of a tree below the first layer; 0 for any |
| `near_2d` | 0 | In a closed stand, the distance in X and Y between any two trees, in the place of `dist_2d` and `dist_3d`. With 0 all tops of the first layer are trees there |
| `cover_min` | -1 | A stand is closed when at least this share of its first returns is above 2; 0 is always, -1 never. It goes by the whole chunk |
| `zmin`, `zmin_surface` | 0 | The least height of a tree below the first layer, and of one in it |
| `lit_union` | `false` | Whether a tree that is too deep, but by at most 5, stays when three quarters of the returns around it are first returns |
| `report` | `"z"` | The height of a tree: `z` is that of its layer, `zrep` that of the points above it without a gap of more than 1.5 |
| `filter` | none | The points looked at |
| `output` | none | The file of the tops, `.geojson`, `.fgb` (FlatGeobuf) or `.gpkg` (GeoPackage); with a `*` [one for each chunk](#names-of-the-outputs) |

Heights are those above the ground: [normalize](#transform_with) the points
before. Coordinates in degrees are refused. The tops are at the centres of cells,
and can be the `connect2` of [`region_growing`](#region_growing) and
[`random_walker`](#random_walker) and the `connect` of
[`neighborhood_metrics`](#neighborhood_metrics). Of two trees in one cell of a
raster only the higher gets a crown.

The keys from `depth_max` on leave out candidates that lie too deep to be sure
of, and are off by default. The *depth* is how far the highest point in a column
of 1 to 3 around a candidate, with some 8 first returns, is above it.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "multichm", "res": 0.5, "ws": 3, "min_height": 5,
     "output": "trees.geojson"}
  ]
}
```

With wider windows for higher trees and the rules for closed stands:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "multichm", "res": 0.5, "ws_lut": [2, 5], "ws_lut_min": 5,
     "ws_lut_step": 25, "depth_max": 8, "near_2d": 2, "cover_min": 0.6,
     "output": "trees.geojson"}
  ]
}
```

Unlike the fork: trees in cells whose centre is beyond the box of the points are
there.

### `neighborhood_metrics`

Computes metrics of the points around each tree that a `local_maximum` found,
and writes them as points with an attribute for each metric.

| Key | Default | Meaning |
|---|---|---|
| `connect` | required | The `uid` of the stage that finds the trees |
| `metrics` | required | The metrics, those of [`rasterize`](#rasterize), such as `z_mean` or `count`; none of them twice |
| `k` | 0 | How many of the nearest points count; 0 for all within `r` |
| `r` | 0 | How near a point is, in the units of the coordinates; 0 for any distance |
| `filter` | none | The points that count |
| `output` | none | The file, `.geojson`, `.fgb` (FlatGeobuf) or `.gpkg` (GeoPackage); with a `*` [one for each chunk](#names-of-the-outputs). Without it the stage does nothing |

It needs a stage that finds trees before it, and `k`, `r` or both: with both, the
nearest `k` of those within `r`. The distance is that in space from the place of
the tree, the top itself. The attribute `id` is the number of the tree, the one
that it has in the file of the tops.

A tree without a point near it has a `count` of 0 and no value for the other
metrics. So has a metric that its points do not define, such as the deviation of
one point.

It reads a buffer of `r` by itself, and one of 10 m, converted by the CRS, when
there is no `r`. Where points are so sparse that a neighbour may lie beyond, a
warning counts the trees, and names the `buffer` that finds them when it can.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "local_maximum", "uid": "trees", "ws": 5, "min_height": 3},
    {"algoname": "neighborhood_metrics", "connect": "trees", "k": 20,
     "metrics": ["z_mean", "z_sd", "i_mean"], "output": "around.geojson"}
  ]
}
```

Unlike lasR: `r` is the distance itself, where lasR looks only as far as its
square root, as a warning says for any `r` but 1; features have numbers, a tree
at the edge of a chunk has its neighbours, and one without any has a `count` of
0, where lasR writes -9999 for all metrics.

### `nothing`

Does nothing with the points, for measuring how long a read takes.

| Key | Default | Meaning |
|---|---|---|
| `read` | `false` | Asks for the points |
| `stream` | `false` | Asks for them batch by batch |
| `loop` | `false` | Asks for them in memory, a chunk at a time |

With any of them it needs a reader before it; with none, no point is read.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "nothing", "stream": true}
  ]
}
```

### `pit_fill`

Fills the pits of a raster of the canopy and takes off its spikes: cells that
lie far below or above those around them get a height made of the nearest sound
ones in the four directions.

| Key | Default | Meaning |
|---|---|---|
| `connect` | required | The `uid` of the stage whose raster it takes, which has one band |
| `lap_size` | 3 | The side of the window in which a cell is compared with others, in cells |
| `thr_lap` | 0.1 | A cell is a pit when the comparison gives more than this. A lower value finds more |
| `thr_spk` | -0.1 | A cell is a spike when it gives less than this |
| `med_size` | 3 | The side of the window whose median the new height is, in cells |
| `dil_radius` | 0 | How far around a pit or a spike cells are replaced too, in cells |
| `output` | none | The file, named as that of [`rasterize`](#rasterize) |

It takes the raster of a `rasterize`, a `spikefree`, a `load_raster`, whose file
is as for [`focal`](#focal), a `focal` or another `pit_fill`. It needs no buffer
to be asked for: it reads that of 20 cells and the windows by itself.

The cells along the edge of the data, and around each larger gap in it, count as
pits or spikes and lose their value. With a `dil_radius` more of them do: with
2, a small raster can lose more than half of its cells.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "uid": "top", "res": 5, "window": 15,
     "method": "max"},
    {"algoname": "pit_fill", "connect": "top", "output": "canopy.tif"}
  ]
}
```

Unlike lasR: the buffer holds all the cells that a pit is filled from, so that a
run in chunks has no seam.

### `random_walker`

Finds the crowns of trees as [`region_growing`](#region_growing) does, but in
another way: a cell belongs to the tree that a walker from it most likely comes to
first, who steps rather to a cell of nearly the same height than up or down. Edges
between crowns so lie in the valleys. It is a stage of the fork
[devakellc/lasR](https://github.com/devakellc/lasR), not of lasR.

| Key | Default | Meaning |
|---|---|---|
| `connect1` | required | The `uid` of the stage with the raster of heights, as for `region_growing` |
| `connect2` | required | The `uid` of the `local_maximum` or the [`multichm`](#multichm) with the trees |
| `th_tree` | 2 | Walkers take no cell lower than this |
| `th_cr` | 0.55 | A cell of a crown is not lower than this times the top |
| `max_cr` | 20 | The largest diameter of a crown |
| `beta` | 1 | How much a step up or down is avoided; 0 for not at all. The heights are taken between 0 and 1, the lowest and the highest of the raster, so that values of 10 to 1,000 make a difference |
| `output` | none | The file, `.tif`, `.tiff` or `.vrt`, as for [`rasterize`](#rasterize) |

The raster, its numbers and who can take it are those of
[`region_growing`](#region_growing). The time goes with the square of `max_cr`
for each tree.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "uid": "heights", "res": 5, "method": "max"},
    {"algoname": "local_maximum", "uid": "trees", "connect": "heights",
     "ws": 15},
    {"algoname": "random_walker", "connect1": "heights", "connect2": "trees",
     "max_cr": 30, "beta": 100, "output": "crowns.tif"}
  ]
}
```

Unlike the fork: of two trees in one cell the higher has the crown.

### `rasterize`

Makes a raster: of the points in each cell it computes one value for each
metric, such as the highest `Z`; or, with `connect`, it takes the values of a
[`triangulate`](#triangulate), such as the heights of the ground.

| Key | Default | Meaning |
|---|---|---|
| `res` | required | The side of a cell, in the units of the coordinates |
| `method` | required without `connect` | One [metric](#metrics) or an array of them; each is a band |
| `connect` | none | The `uid` of the `triangulate` whose values the cells take |
| `window` | that of `res` | The side of the square around the centre of a cell whose points count for it. One larger than `res` smooths and fills gaps |
| `default_value` | none | The value of a cell that has points, all of which the `filter` leaves out |
| `output` | none | The file, `.tif`, `.tiff` or `.vrt`. Without it no file is made, and the raster is for later stages alone |
| `filter` | none | The points that count |

It reads by itself the buffer that its cells need. A cell without a point is
no-data. A raster of nothing but `max`, `min` and `count`, without a larger
window, is made batch by batch in little memory; `default_value` has no effect
on it.

With `connect` the value of a cell is that of the triangle at its centre, in one
band, and a cell whose centre is in no triangle is no-data. The points are those
of the triangulation: `method`, `window`, `default_value` and `filter` are
errors beside `connect`. One warning for the run counts the cells that points
beyond the buffer of their chunk could change: first those with a value, then
those without, which are most where points are far apart. A `buffer` wider than
the gaps in the points helps, but not everywhere at the outer edge. When `focal`
or `pit_fill` take the raster, the warning is for what they write, and names the
stage; for each of them when several take one raster.

The name of `output` says how many files there are:

- `top.tif` is one GeoTIFF for the run. It is the same whatever the chunks.
- `top/*.tif` is [one for each chunk](#names-of-the-outputs).
- `top.vrt` is one for each chunk, such as `west_top.tif`, and a virtual raster
  that shows them as one. All get their names together when the run ends. A run
  that is killed at that moment can leave new files and no `.vrt`.

A file for each chunk has cells of its own, as in lasR: a point on the edge of a
chunk counts by the edges of that file. So along the edges of chunks a `.vrt`
can differ from the same raster in one file, in which a point on a line between
two cells is always in the one to the south or to the east. With chunks of a
size and no buffer a point on an edge that two chunks share counts in the files
of both; with a buffer one on a south or an east edge can be in no file. Where
each point has to count once, write one file.

The files are read by GDAL and QGIS, and have the CRS of the points as far as a
GeoTIFF can say it, else a warning.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "res": 10, "method": ["max", "count"],
     "output": "top.tif", "filter": "Classification != 7"}
  ]
}
```

gives the names of the files, in the order of the chunks, and for a `.vrt` that
name alone:

```json
[{"rasterize": ["top.tif"]}]
```

A virtual raster of the mean height, smoothed over 30 units, with a file for
each square of 50:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 50},
    {"algoname": "reader"},
    {"algoname": "rasterize", "res": 10, "window": 30, "method": "z_mean",
     "output": "means/mean.vrt"}
  ]
}
```

`lasrust plan` shows for these two what the stage costs: the mode `streaming` for
the first, `loaded` with a buffer for the second, whose chunks are larger by the
points around them.

A model of the ground, from the triangles of its points. The points of these
tiles are far apart, so that one chunk takes them all, and no warning comes:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 1000},
    {"algoname": "reader"},
    {"algoname": "triangulate", "uid": "ground", "max_edge": 0,
     "use_attribute": "Z", "filter": "Classification == 2"},
    {"algoname": "rasterize", "connect": "ground", "res": 5,
     "output": "ground.tif"}
  ]
}
```

**Queries that meet, and files by themselves:** these paragraphs are for runs
with several queries, or with `independent_files`.

Where files are read alone with `independent_files`, or queries overlap, a cell
of a raster in one file takes the value of any chunk that has one before the
`default_value` of another. This does not hold for two other outputs. In a
`.vrt` the default in the file of one chunk can hide the value in that of
another. And `focal` and `pit_fill` take a default as a value in each chunk, so
that their raster can keep what an earlier chunk made of a default where the
raster before them has a value.

Where queries meet, a point counts once, for the first query that has it. When
the chunk of that one fails under `--keep-going`, or its reader leaves the point
out with `head`, no other query counts it. Without a buffer `max`, `min` and
`count` are put together over the queries, and the counts add up. With a buffer
the cells at the rim of a query take the points of the buffer too, for every
metric, and a cell that several queries reach has the value of the earliest that
has one. A metric such as `z_mean`, or a larger `window`, brings a buffer of its
own: the `count` of the cells at a rim can be higher with one beside it than
alone. Behind a `transform_with` a matrix, `max`, `min` and `count` leave the
buffer out.

Unlike lasR: one raster for the run does not depend on how it is cut into
chunks, where lasR loses or changes cells along the edges; with `connect` that
holds for all cells but those of the warning, and those in a gap between files
(see [`triangulate`](#triangulate)). Other formats of GDAL are not written.

### `region_growing`

Finds the crowns of trees in a raster of heights. From the top of each tree, one
of an earlier `local_maximum`, a crown takes in one cell after the other. It
writes a raster whose cells hold the number of their tree, the `id` that the
tree has among the features of `local_maximum`. Cells without a crown are
no-data.

| Key | Default | Meaning |
|---|---|---|
| `connect1` | required | The `uid` of the stage with the raster of heights: a [`rasterize`](#rasterize), `spikefree`, `focal`, `pit_fill` or `load_raster`; its first band counts |
| `connect2` | required | The `uid` of the `local_maximum` or the [`multichm`](#multichm) with the trees |
| `th_tree` | 2 | A cell of a crown is above this height |
| `th_seed`, `th_cr` | 0.45, 0.55 | A cell of a crown is above one of two heights at least: `th_seed` times that of the top, or `th_cr` times the mean of the crown so far |
| `max_cr` | 20 | The largest diameter of a crown: the centre of its cells is nearer to the top than half of it |
| `output` | none | The file, `.tif`, `.tiff` or `.vrt`, as for [`rasterize`](#rasterize) |

It reads by itself a buffer of `max_cr`. A crown hangs on those beside it, so
that a chunk can differ in a few cells from a run in one: with a smaller
`max_cr` than the crowns have more do. `max_cr` also bounds the work. All
files, also those of each chunk, get their names when the run ends, for the
numbers are known then.

The trees should come from the same raster: a warning says when they are those
of points or of another one. Of two trees in one cell the higher has the crown,
and one in a cell without data has none. A warning counts the trees without a
crown.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "uid": "heights", "res": 5, "method": "max"},
    {"algoname": "local_maximum", "uid": "trees", "connect": "heights",
     "ws": 15},
    {"algoname": "region_growing", "connect1": "heights", "connect2": "trees",
     "max_cr": 30, "output": "crowns.tif"}
  ]
}
```

To label points with the number of their tree, connect `transform_with` to this
stage, with `"operator": "="` and the name of an attribute in
`store_in_attribute`:

- `bilinear` must be `false` then, which is not its default in lasR's R
  function: a mean of two numbers is that of a third tree.
- A point in a cell without a crown gets the number of the nearest tree, as in
  lasR. Who wants only the points under a crown removes the low ones before,
  with [`filter`](#filter).
- The run must have one chunk. With several, write the crowns in one run and
  take them in a second with [`load_raster`](#load_raster).

No other operator and no other stage takes these crowns, `write_cog` neither:
write them with `output`.

Unlike lasR: the numbers are those of the features in a run of several chunks
too, where lasR's have gaps and doubles; a tree whose cell has no data has no
crown, where lasR gives it one of all that is above `th_tree`; and a cell at
half of `max_cr` is always outside. As in lasR, and not as its manual says, the
lower of the two heights of `th_seed` and `th_cr` counts.

### `remove_attribute`

Removes attributes. A name that no source has nor a stage before it adds is no
error, and is told in a warning. `remove_attributes` is the same stage. Of these
keys it takes one:

| Key | Default | Meaning |
|---|---|---|
| `name` | none | The full name of one attribute. A short one, such as `i`, is that of none, and nothing is removed |
| `names` | none | An array of such names |
| `keep` | none | An array of the names to keep, as for [`keep_attributes`](#keep_attributes) |

The coordinates cannot be removed. An attribute that is removed before a stage
uses it is not decoded, which saves time.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "remove_attribute", "name": "UserData"},
    {"algoname": "remove_attributes", "names": ["PointSourceID", "ScanAngle"]},
    {"algoname": "summarise"}
  ]
}
```

Unlike lasR: removing a flag leaves the other flags as they are.

### `remove_rgb`

Removes the colours `R`, `G` and `B`. It has no keys.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "remove_rgb"},
    {"algoname": "summarise"}
  ]
}
```

### `sampling_pixel`

Thins the points to one for each cell of a grid.

| Key | Default | Meaning |
|---|---|---|
| `res` | required | The side of the cells, in the units of the coordinates |
| `method` | `random` | Which point stays: `random` any, `max` and `min` that with the highest or lowest value |
| `use_attribute` | `Z` | The attribute whose value `max` and `min` compare |
| `shuffle_size` | 10000 | For `random`: above 0 the points are taken in a random order, whatever the number; 0 or less takes them in the order of the files |
| `filter` | none | The points that it thins; the others stay |

The cells lie on whole multiples of `res`. Of several points with the same
value the first stays, in the order of the files. It reads a buffer of `res` by
itself, a little more for the queries of a reader.

The random order is made from the points themselves, so that the same points
stay in every run and however the run is cut into chunks.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles"},
    {"algoname": "reader"},
    {"algoname": "sampling_pixel", "res": 5, "method": "max",
     "use_attribute": "Intensity"},
    {"algoname": "write_las", "output": "brightest.laz"}
  ]
}
```

Unlike lasR: the result does not depend on the chunks. `random` keeps as many
points as lasR, but not the same ones, unless `shuffle_size` is 0.

### `sampling_poisson`

Thins the points so that no two are nearer to each other than a distance, and
fills the space as far as that allows.

| Key | Default | Meaning |
|---|---|---|
| `distance` | required | The least distance in space, in the units of the coordinates |
| `shuffle_size` | 10000 | Above 0 the points are taken in a random order, whatever the number; 0 or less takes them in the order of the files |
| `filter` | none | The points that it thins; the others stay |

It reads a buffer of 5 times `distance` by itself, and of `distance` in the
order of the files. Whether a point stays depends on the points around it, for
these on those around them, and so on. So other chunks can keep a few other
points, and two points on either side of an edge can be nearer than `distance`.
In the order of the files this is frequent, and a warning says so when there are
several chunks. That order also keeps more points than a random one.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles"},
    {"algoname": "reader"},
    {"algoname": "sampling_poisson", "distance": 2},
    {"algoname": "write_las", "output": "thinned.laz"}
  ]
}
```

Unlike lasR: a random order keeps about as many points as lasR, but not the same
ones, and the same ones in every run.

### `sampling_voxel`

Thins the points to one for each voxel, a cube in space.

| Key | Default | Meaning |
|---|---|---|
| `res` | required | The side of the voxels, in the units of the coordinates |
| `method` | `random` | Which point stays; there is no other |
| `shuffle_size` | 10000 | Above 0 the points are taken in a random order, whatever the number; 0 or less takes them in the order of the files |
| `filter` | none | The points that it thins; the others stay |

The voxels lie on whole multiples of `res`. It reads a buffer of `res` by
itself, a little more for the queries of a reader.

The random order is made from the points themselves, so that the same points
stay in every run and however the run is cut into chunks.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles"},
    {"algoname": "reader"},
    {"algoname": "sampling_voxel", "res": 2},
    {"algoname": "summarise"}
  ]
}
```

Unlike lasR: the result does not depend on the chunks. It keeps as many points
as lasR, but not the same ones, unless `shuffle_size` is 0.

### `set_crs`

Replaces the CRS that the stages after it see. The coordinates stay as they are:
it is for points whose files name a wrong CRS or none.
[`transform_crs`](#transform_crs) takes points to another one.

| Key | Default | Meaning |
|---|---|---|
| `epsg` | 0 | An EPSG code; 0 for none |
| `wkt` | `""` | A WKT, or codes as text, `EPSG:26917` or with that of the heights `EPSG:26917+5703`; empty for none |

It takes one of the two, or both, and then the WKT counts. It needs no points.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "set_crs", "epsg": 26917},
    {"algoname": "summarise"}
  ]
}
```

Unlike lasR: with both keys the WKT counts, not the code; and with neither the
stage is an error and does not remove the CRS.

### `sort`

Puts the points of each chunk in the order of squares of 50 m, row by row from
the north and in a row from the west. Those of a square keep their order.

| Key | Default | Meaning |
|---|---|---|
| `spatial` | `true` | `false` leaves the points as they are |

It takes no `filter`. It is of use for points that lie in no order: a file that
follows the flight lines or tiles already gets no smaller by it.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles"},
    {"algoname": "reader"},
    {"algoname": "sort"},
    {"algoname": "write_las", "output": "sorted.laz"}
  ]
}
```

Unlike lasR: the squares have 50 m also where the CRS is in feet; those of lasR
have 15 feet there.

### `spikefree`

Makes a raster of the canopy without pits: a triangulation from the highest
point down, whose small triangles are frozen as soon as the points still to come
lie well below them.

| Key | Default | Meaning |
|---|---|---|
| `res` | 1 | The side of a cell, in the units of the coordinates |
| `freeze_distance` | 0.5 | The longest side of a triangle that is frozen, in the units of the coordinates. About three times the distance between points is a good value; 0 takes it from the density around each place |
| `height_buffer` | 0.5 | How far below a triangle the next point must lie before it is frozen, in the units of `Z` |
| `output` | none | The file, named as that of [`rasterize`](#rasterize) |
| `filter` | none | The points that count, such as `ReturnNumber == 1` |

It reads a buffer of 20 m by itself. Each chunk has its own triangulation: near
its edges some cells can differ from those of the whole, fewer with a larger
`buffer`. Between files that do not touch, a run by file has no data, where one
chunk has what its triangles span.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "spikefree", "uid": "canopy", "res": 5, "freeze_distance": 20,
     "filter": "ReturnNumber == 1", "output": "canopy.tif"},
    {"algoname": "focal", "connect": "canopy", "size": 15,
     "output": "smooth.tif"}
  ]
}
```

Unlike lasR: points of one height come in an order that does not depend on the
file, so that a few cells differ from lasR's, and a chunk reads 20 m around it,
where lasR reads 2, so that fewer cells at its edges are wrong.

### `stop_if`

Skips the stages after it for some chunks. A chunk that no stage before it needs
is not even read when it stands before the reader. Where queries overlap, a
raster after it takes the points that a stopped query shares with others from
the first of these that is not stopped.

| Key | Default | Meaning |
|---|---|---|
| `condition` | required | `outside_bbox` or `chunk_id_below` |
| `xmin`, `ymin`, `xmax`, `ymax` | required by `outside_bbox` | A box: chunks that do not touch it stop |
| `index` | required by `chunk_id_below` | A number: chunks whose index, counted from 0, is below `index` - 1 stop |

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 25},
    {"algoname": "stop_if", "condition": "outside_bbox",
     "xmin": 1010, "ymin": 2010, "xmax": 1040, "ymax": 2040},
    {"algoname": "reader"},
    {"algoname": "summarise"}
  ]
}
```

Of the two chunks here, one for each tile, the first is skipped with an `index`
of 2:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "stop_if", "condition": "chunk_id_below", "index": 2},
    {"algoname": "reader"},
    {"algoname": "summarise"}
  ]
}
```

A triangle at the edge of a stopped file or square belongs to one chunk, and
when that is the stopped one no other writes it. So two runs, of which each
stops the files that the other does not, have each triangle once together. To
have the triangles along the edge in one run, leave the file out by `noprocess`
instead: its neighbour writes them.

Between two stages that write triangles, `triangulate` with an `output` or
[`hulls`](#hulls) with `connect`, it cannot stop a query of which another one
reads points, for its buffer too, when the later stage writes one file for the
run. Put it before the first of them, or use two runs.

Unlike lasR: it works in every pipeline, also in one that streams.

### `summarise`

Counts the points that meet its filter, over all chunks, and gives metrics of
each chunk.

| Key | Default | Meaning |
|---|---|---|
| `zwbin` | 2 | The width of the bins of the histogram of Z |
| `iwbin` | 50 | The width of the bins of the histogram of the intensity |
| `metrics` | none | An array of [metrics](#metrics), one value for each chunk |
| `filter` | none | The points to count |

It looks at `Z`, `Intensity`, `Classification`, `ReturnNumber`,
`NumberOfReturns`, `Withheld` and `Synthetic`: one that an earlier stage removed
counts as 0, with a warning. Points of the buffer do not count.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "summarise", "zwbin": 10, "iwbin": 1000,
     "metrics": ["count", "z_max"], "filter": "ReturnNumber == 1"}
  ]
}
```

gives, on two tiles without a CRS:

```json
[
  {
    "summary": {
      "area": 20002.0,
      "crs": {"epsg": 0, "wkt": ""},
      "density": 0.011248875112488751,
      "i_histogram": [
        {"bin": 0, "count": 57}, {"bin": 1, "count": 59},
        {"bin": 2, "count": 53}, {"bin": 3, "count": 56}
      ],
      "metrics": {"count": [112.0, 113.0], "z_max": [120.0, 119.83999633789062]},
      "npoints": 225,
      "npoints_per_class": [[1, 25], [2, 200]],
      "npoints_per_return": [[1, 225]],
      "nsingle": 225,
      "nsynthetic": 0,
      "nwithheld": 0,
      "pulse_density": 0.011248875112488751,
      "z_histogram": [
        {"bin": 10, "count": 112}, {"bin": 11, "count": 112},
        {"bin": 12, "count": 1}
      ]
    }
  }
]
```

| Member | Holds |
|---|---|
| `area` | The area of the chunks, in the units of the coordinates |
| `density`, `pulse_density` | Points, and first returns, over that area |
| `npoints`, `nsingle`, `nwithheld`, `nsynthetic` | Numbers of points: all, single returns, and those with the flag |
| `npoints_per_class`, `npoints_per_return` | Pairs of a class or a return number and its number of points |
| `z_histogram`, `i_histogram` | The bins that hold points: bin `b` of width `w` goes from `b` × `w` to (`b` + 1) × `w` |
| `metrics` | For each metric an array with a value for each chunk, in the order of the chunks |
| `crs` | The EPSG code, 0 when there is none, and the WKT, empty when there is none |

### `svd`

Gives each point attributes for the shape that its neighbours have: a line, a
plane, a cloud. They come from the three eigenvalues of the covariance of the
places of the neighbours, λ1 ≥ λ2 ≥ λ3, and from their directions. lasR's
function for it is `geometry_features()`.

| Key | Default | Meaning |
|---|---|---|
| `k` | 0 | How many of the nearest points are the neighbours, the point itself among them; 0 for all within `r` |
| `r` | 0 | How near a neighbour is, in the units of the coordinates; 0 for any distance |
| `features` | none | What is recorded: the letters of the next table in any order, or `*` for all |
| `always_up` | `false` | Turns `normalX`, `normalY` and `normalZ` so that they never point down |
| `filter` | none | The points that count as neighbours and that get the values |

| Letter | Attributes |
|---|---|
| `C` | `coeff00` to `coeff22`: the first digit is the axis, X, Y or Z, the second the direction, of λ1, λ2 or λ3 |
| `E` | `lambda1`, `lambda2`, `lambda3` |
| `a` | `anisotropy`, (λ1 - λ3) / λ1 |
| `p` | `planarity`, (λ2 - λ3) / λ1 |
| `s` | `sphericity`, λ3 / λ1 |
| `l` | `linearity`, (λ1 - λ2) / λ1 |
| `o` | `omnivariance`, the cube root of λ1 λ2 λ3 |
| `c` | `curvature`, λ3 / (λ1 + λ2 + λ3) |
| `e` | `eigensum`, λ1 + λ2 + λ3 |
| `i` | `inclination`, the angle between the normal and the vertical, 0 to 90 degrees |
| `n` | `normalX`, `normalY`, `normalZ`: the direction of λ3 |

It needs `k`, `r` or both: with both, the nearest `k` of those within `r`.
Without `features` it does nothing. The attributes are 32-bit numbers with a
decimal point. Points that the filter leaves out have 0, or what an earlier
`svd` gave them. An attribute of the same name and another type is an error.

It reads a buffer of `r` by itself, and one of 10 m, converted by the CRS, when
there is no `r`. Where points are so sparse that a neighbour may lie beyond, a
warning counts them, and names the `buffer` that finds them when it can.

With fewer than three neighbours, or all at one place, there is no shape: λ1 to
λ3, `omnivariance` and `eigensum` are 0, and the others are not a number. The
sign of a direction has no meaning: its largest component is positive.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "forest.copc.laz"},
    {"algoname": "reader"},
    {"algoname": "svd", "k": 10, "features": "pin", "always_up": true},
    {"algoname": "write_las", "output": "shapes.laz"}
  ]
}
```

Unlike lasR: `r` is the distance itself, where lasR looks only as far as its
square root, as a warning says for any `r` but 1; points at the edge of a chunk
have their neighbours, and a point without a shape does not get the normal of a
wall.

### `transform_crs`

Takes the points to another CRS: X and Y become those of the new one, and what
later stages write is in it. Z stays as it is. It is a stage of
[a fork of lasR](https://github.com/devakellc/lasR).

| Key | Default | Meaning |
|---|---|---|
| `epsg` | 0 | The EPSG code of the new CRS; 0 for none |
| `wkt` | `""` | Its WKT, or its codes as text, as in [`set_crs`](#set_crs); empty for none |

It takes one of the two, or both, and then the WKT counts. The points must have
a CRS: give it with a [`set_crs`](#set_crs) before the stage when the files do
not name theirs, or name a wrong one. All files must have the same.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "set_crs", "epsg": 26917},
    {"algoname": "transform_crs", "epsg": 3161},
    {"algoname": "write_las", "output": "out/*.laz"}
  ]
}
```

**What can follow.** Stages that look at each point by itself, such as filters,
`write_las` and `summarise`, follow in any run. Those that look at neighbours,
and those that make or read a raster, need a run of one chunk after it. For
larger data write the points first, as above, and make the rasters in a second
run over these files. Lengths such as `res` are in the units of the new CRS.

**The coordinates** are computed by `lasrust` itself and agree with PROJ within a
millimetre. Between projected CRS the points keep their step, such as 0.01. In
degrees it is 0.00000001, about a millimetre, or ten times that for data wider
than 20 degrees; from degrees to metres it is 0.001, or 0.01 for data wider than
2,000 km. A point that has no place in the new CRS is deleted, and a warning
counts them.

**Datums.** `lasrust` has no grids. NAD83, ETRS89 and others like them are taken
for the same as WGS 84, from which they lie up to a metre or two apart, and other
datums go by the parameters of the CRS, right to some metres; a warning names
both. Two datums without parameters, such as NAD27 to NAD83, are an error. So is
a CRS with a projection that is not here, such as the polyconic one.

**Heights** are never changed. A new CRS without a vertical part gets that of the
points; one with another vertical part than that of the points is an error.

Unlike the fork: it uses PROJ, with grids where they are installed, changes
heights too, runs stages with rasters in several chunks, and takes files of
several CRS together. Its steps are 0.0000001 degrees, and 0.01 from degrees to
metres.

### `transform_with`

Gives the points heights above the ground, from the triangles of an earlier
[`triangulate`](#triangulate) or from the raster of an earlier stage, or moves
them by the matrix of a [`load_matrix`](#load_matrix). It can also give them the
numbers of the trees whose crowns a [`region_growing`](#region_growing) made.
The raster is that of a [`rasterize`](#rasterize), a
[`load_raster`](#load_raster), a [`spikefree`](#spikefree), a [`focal`](#focal)
or a [`pit_fill`](#pit_fill).

| Key | Default | Meaning |
|---|---|---|
| `connect` | required | The `uid` of the stage that has the triangles, the raster or the matrix |
| `operator` | `-` | What is done with the value of the triangles or the raster at a point: `-` takes it from Z, `+` adds it to Z, `=` stores it as it is |
| `store_in_attribute` | none | The attribute that takes the result, which `=` needs; without it Z does |
| `bilinear` | `true` | Of a raster: the value between the centres of the four cells around the point; with `false`, that of its own cell |

The last three are without effect on a matrix.

With triangles or a raster, the attribute must be there, such as from an
[`add_attribute`](#add_attribute), and be an `int` or a `double`. An `int` whose
scale is 1 takes the scale of Z, so that it holds more than whole metres. The
points that `=` leaves keep their values, but for one too large for that scale,
of which a warning tells. Of a raster with several bands the first counts.
Triangles, or a raster that `rasterize` made, from before a matrix moved the
points are an error: they lie where the points were.

With triangles, a point takes the value between the corners of its triangle, and
outside all of them that of the nearest corner. One point to triangulate is
therefore enough for a chunk. In a hole that `max_edge` leaves there is no
value.

A point beside the raster, or in a cell without data, takes the value of the
nearest cell that has one. In a run of several chunks that cell can be beyond
what the chunk read, as can points that would change its triangles: a warning
then counts the points whose value is not sure, and a `buffer` wider than the
gaps helps. A file that is run alone, with `independent_files`, is sure of all
of them but where a raster from `load_raster` goes on beside it, or where a
large COPC or EPT source is cut into pieces as in any run. When none of the
cells that a chunk read has a value, its points get none, although a cell
farther away may have one: `-` and `+` delete them, and `=` leaves them as they
are. With `-` and `+` a warning names the chunk and counts the points that are
gone, and the one about values that are not sure counts them too where a larger
`buffer` could have kept them.

With a matrix, the new coordinates are rounded to the step of the file. After
one that tilts, or that `check` of `load_matrix` let pass, no stage that looks
at neighbours can follow, unless the run has one chunk. After any matrix, a
stage that makes or reads a raster, such as `rasterize`, can follow only in a
run of one chunk.

This gives the points their heights above the ground, by the triangles of the
ground points. One chunk takes all points, as these tiles are far apart:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 1000},
    {"algoname": "reader"},
    {"algoname": "triangulate", "uid": "ground", "max_edge": 0,
     "use_attribute": "Z", "filter": "Classification == 2"},
    {"algoname": "transform_with", "connect": "ground"},
    {"algoname": "write_las", "output": "above.laz"}
  ]
}
```

This makes a model of the ground and takes it from the heights, without writing
the model. One chunk takes all points, as those of these tiles are far apart:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 1000},
    {"algoname": "reader"},
    {"algoname": "triangulate", "uid": "mesh", "max_edge": 0,
     "use_attribute": "Z", "filter": "Classification == 2"},
    {"algoname": "rasterize", "connect": "mesh", "uid": "ground", "res": 5},
    {"algoname": "transform_with", "connect": "ground"},
    {"algoname": "write_las", "output": "normalized.laz"}
  ]
}
```

This stores the height of each point above the lowest one near it, with the
raster that the first example of `load_raster` writes:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "buffer": 50},
    {"algoname": "reader"},
    {"algoname": "add_attribute", "name": "HAG", "data_type": "int",
     "description": "Height above ground"},
    {"algoname": "load_raster", "uid": "lowest", "file": "heights.tif",
     "band": 2},
    {"algoname": "transform_with", "connect": "lowest",
     "store_in_attribute": "HAG"},
    {"algoname": "write_las", "output": "above_ground.laz"}
  ]
}
```

This turns the points by 90 degrees around the origin and shifts them:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "load_matrix", "uid": "turn",
     "matrix": [0, -1, 0, 5000, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]},
    {"algoname": "transform_with", "connect": "turn"},
    {"algoname": "write_las", "output": "turned.laz"}
  ]
}
```

Unlike lasR: a chunk reads the cells of the raster that it needs beyond its
points, so that heights at its edge are right; what is deleted or not sure is
told; a chunk with one or two points to triangulate has heights, where lasR
deletes its points; and coordinates moved by a matrix are rounded, not cut off.

### `triangulate`

Joins the points of a chunk to triangles (a Delaunay triangulation), between
whose corners a later stage reads heights or another value:
[`rasterize`](#rasterize) with `connect` makes a raster of it,
[`transform_with`](#transform_with) gives the points heights above it, and
[`hulls`](#hulls) writes its outline. With an `output` it writes the triangles.

| Key | Default | Meaning |
|---|---|---|
| `max_edge` | required | The longest edge that a triangle may have, in the units of the coordinates. Longer ones leave a hole. 0 for no limit |
| `use_attribute` | required | The [attribute](#filters) whose values the triangles have, `Z` for heights |
| `filter` | none | The points to join, such as those of the ground |
| `output` | none | A `.geojson`, `.fgb` or `.gpkg` file for the triangles, or [one for each chunk](#names-of-the-outputs) with a `*` in its name |

It reads by itself a buffer of 20 metres. Of several points at one place in x
and y the highest counts. A chunk whose points are fewer than three, or all on
one line, has no triangles.

A triangle in a gap without points is as large as the gap. Where the buffer does
not show that no other point belongs in it, another chunk could have other
triangles there, and the stage that takes the values says so in a warning: give
a `buffer` wider than the gap, or a `max_edge` that is less than the buffer,
which leaves few such triangles.

Behind [`classify_with_sor`](#classify_with_sor),
[`classify_with_csf`](#classify_with_csf) or
[`classify_with_ptd`](#classify_with_ptd), which decide for each chunk by
itself, other cells can differ too from a run in one chunk, and are not counted.
A warning names the stage.

This makes a raster of the intensity, with holes where the points are more than
30 units apart:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 1000},
    {"algoname": "reader"},
    {"algoname": "triangulate", "uid": "mesh", "max_edge": 30,
     "use_attribute": "Intensity"},
    {"algoname": "rasterize", "connect": "mesh", "res": 5,
     "output": "intensity.tif"}
  ]
}
```

A gap between files that do not touch stays no-data when each file is a chunk,
as in lasR. A run in one chunk, such as one with a large `chunk`, can fill it
with triangles that span it.

The triangles keep the values that the points have at this place of the
pipeline. A terrain model can so be made of them after `transform_with` has
taken the ground from the heights.

The `output` has the triangles as polygons with the heights of their corners,
whatever `use_attribute` is, up to 50,000 in one feature, so that GDAL, and with
it QGIS, R and Python, opens the file. Each is of the chunk that has its first
corner from the west, as for [`hulls`](#hulls). A million points make two
million triangles and a file of about 250 MB: filter the points first, to those
of the ground for one, or write one file for each chunk.

Unlike lasR: values that points outside the buffer could change are counted in a
warning, nothing is made when no later stage takes the triangles and there is no
`output`, and later changes of the points do not change the values of the
triangles. In lasR a terrain model that is made after the heights were
normalised is 0 everywhere; a pipeline that for this reason makes it before
gives the same here. A chunk without triangles writes none, where lasR ends with
a crash, and a triangle at the edge of two chunks is written by one.

### `write_las`

Writes the points to LAS, LAZ or COPC files, by the extension of the name.

| Key | Default | Meaning |
|---|---|---|
| `output` | required | The name, which ends in `.las`, `.laz` or, for a COPC file, `.copc.laz` |
| `filter` | none | The points to write |
| `version` | what the points need | The minor version of LAS, 0 to 4 for LAS 1.0 to 1.4 |
| `pdrf` | what the points need | The point format: 0 to 3, or 6 to 8, which need LAS 1.4 |
| `keep_buffer` | `false` | Writes the points of the buffer too |
| `gps_time_type` | what the headers say | `week` or `adjusted`: the encoding of the GPS times, for sources whose headers give a wrong one. It changes no time |
| `density` | 128 | COPC: how fine the levels are above the deepest: 64, 128, 256 or 512. A node has a grid of twice as many cells along each side, at most the square root of `max_points_per_chunk`, with one point in a cell |
| `max_depth` | chosen from the points | COPC: the deepest level of the octree, 0 to 16 |
| `max_extra_depth` | 1 | COPC: how many levels deeper than was chosen a part with many points may go, 0 to 16; -1 for as many as it takes. With `max_depth` it has no effect |
| `max_points_per_chunk` | 100000 | COPC: the points above which a node is divided, from 100. Nodes of the deepest level may have more |
| `bbox` | that of the points | COPC: the box of the octree, xmin, ymin, zmin, xmax, ymax and zmax. It must hold every point |

- The name can give one file for each chunk:
  [Names of the outputs](#names-of-the-outputs). A chunk without points to write
  makes no file. One file for the run has the chunks in their order.
- An attribute that the version or the format has no field for is left out, with
  a warning.
- Sources with GPS times of both encodings do not go into one file: that is an
  error, which says what to do.
- Colours stay as they are. Files with colours of 8 bits and files with colours
  of 16 that go into one file keep their numbers, up to 255 and up to 65,535.
- Each chunk of the run is compressed by itself. One LAZ file of many very small
  chunks is therefore larger, by a quarter for chunks of 2,800 points.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "write_las", "output": "ground.laz",
     "filter": "Classification == 2"}
  ]
}
```

gives the names of the files, in the order of the chunks:

```json
[{"write_las": ["ground.laz"]}]
```

One file for each square of 50 units, of LAS 1.4 and format 6:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 50},
    {"algoname": "reader"},
    {"algoname": "write_las", "output": "squares/{XMIN}_{YMIN}.laz",
     "version": 4, "pdrf": 6}
  ]
}
```

The keys marked COPC are for such files, and unknown keys for others. lasR's
`experimental_writer` changes nothing: there is one writer.

A COPC file is LAS 1.4 with format 6, 7 or 8, and a `pdrf` of 0 to 3 becomes the
one of those that has its fields. The file is made once all its points have
come: those that a part of the memory budget does not hold wait in a scratch
file beside the output, or in the directory of `--temp-dir`. It can grow to the
size of the points without compression, 30 bytes for each and more with colours
or extra attributes: some 1.4 GB for 45 million points, five times the COPC
file. It is gone at the end of the run, whatever that is. Writing COPC wants a
`--memory` of about 1 GiB for 8 threads and 2 GiB for 32; with less it can take
more than it was given, and a warning says so.

A warning also names a file with nodes of more points than
`max_points_per_chunk`, which only the deepest level can have. The file is
valid, but a viewer loads such a node whole: with a few points too many there is
nothing to do, and with many times as many a larger `max_depth` divides the
node, unless its points lie in one place.

The same points give the same file, in whatever order they come:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "write_las", "output": "all.copc.laz", "density": 256}
  ]
}
```

Unlike lasR: the format is chosen so that no attribute is lost, a chunk without
points makes no file, and points of the buffer are written only with
`keep_buffer`.

### `write_cog`

Writes the raster of an earlier stage as one Cloud Optimized GeoTIFF, a file
with smaller copies of the raster, its overviews, of which a viewer or a web map
fetches only the parts that it shows.

Use it for rasters that are read over a network, from a web server or S3, and
for large ones that a viewer is to show whole without a wait. For a raster that
stays on the disk and is read by GDAL, QGIS or R, the file that `rasterize`
writes is enough: it has the same cells in the same tiles, takes less room and
is written sooner.

| Key | Default | Meaning |
|---|---|---|
| `connect` | required | The `uid` of the stage that has the raster: `rasterize`, `spikefree`, `focal`, `pit_fill` or `load_raster` |
| `output` | required | The file, `.tif` or `.tiff`, one for the run: no `*` and no tag |
| `resampling` | `bilinear` | How the overviews are made: `nearest`, `bilinear`, `cubic`, `cubicspline`, `lanczos`, `average` or `mode` |

It needs that stage before it, and neither points nor a buffer. The other stage
need not write a file: one without `output` is enough. Where it writes one for
each chunk, the COG shows the whole raster all the same. Of a `load_raster` it
writes what lies in the area of the chunks, and the cells of the file must lie
on multiples of their size, as those of `rasterize` do.

Each overview has half the columns and rows of the one before it, until neither
side is over 512 cells; a raster that small has none. `average` suits heights
and densities, and `mode` or `nearest` suit classes, which must not be mixed.

The file gets its name when the run ends. A chunk that failed in a run with
`--keep-going` leaves cells without data.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "uid": "top", "res": 0.1, "method": "max"},
    {"algoname": "write_cog", "connect": "top", "output": "top_cog.tif",
     "resampling": "average"}
  ]
}
```

gives the name of the file:

```json
[{"write_cog": ["top_cog.tif"]}]
```

The crowns of `region_growing` cannot be its raster yet: their numbers are known
when the run ends, and most ways to make overviews would mix them. The `output`
of that stage writes them as a GeoTIFF.

Unlike lasR: the other stage may be without a file, and not a `region_growing`;
the tiles are compressed with Deflate, not with Zstandard; each band has tiles
of its own; a cell that holds NaN does not spread through the overviews; and an
old `.ovr` beside the file is removed.

### `write_vpc`

Lists the files of `build_catalog` in a virtual point cloud, a `.vpc` file, which
QGIS, PDAL and `lasrust` open in place of the files: with the box, the CRS and the
number of points of each, and its place on the globe.

| Key | Default | Meaning |
|---|---|---|
| `output` | required | The file, whose name ends with `.vpc` and has no `*` |
| `absolute_path` | `false` | `true` lists the files by their full paths; otherwise by the way from the directory of the `.vpc`, so that both can be moved together |
| `use_gpstime` | `false` | `true` gives each file the date of its first point, for files with adjusted standard GPS times; otherwise it is the date in the header, which is often that of the processing |

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "set_crs", "epsg": 26917},
    {"algoname": "write_vpc", "output": "tiles.vpc"}
  ]
}
```

The `set_crs` is for files that do not name their CRS; leave it out for others.

It reads no points and lists the files that the run reads, not those that it
writes, whatever the stages before it do. To list new files, run it over them.

Each file is listed with its own CRS, or all with that of a `set_crs` before the
stage. A file without a CRS is an error, and so is one whose CRS
`lasrust` cannot take to WGS 84: see [`transform_crs`](#transform_crs), which also
says how sure the places on the globe are. The boxes with the heights are in the
coordinates of the files, and exact.

EPT datasets are an error, since a virtual point cloud lists files, and so are
URLs with a query, such as signed ones, which everybody could read in the list.

Unlike lasR: each file has its own CRS, not all that of the first; dates from
the headers are not a day late; and a list of files whose CRS is known by a
horizontal and a vertical code alone has the first, of which a run over it warns.

### `write_lax`

Makes the spatial index (LAX) of every LAS and LAZ file of `build_catalog`, with
which a query or a buffer reads only the parts of a file that it needs. lasR and
LAStools read the same indexes.

| Key | Default | Meaning |
|---|---|---|
| `embedded` | `false` | `true` puts the index into each LAZ file; an uncompressed file gets it beside, all the same |
| `overwrite` | `false` | `true` makes every index anew; otherwise a file that has one is passed over, and so is one with something else of that name beside it, with a warning |

It takes neither `filter` nor `output`, and may stand before the reader, which
every pipeline has. Wherever it stands, the indexes are made first, of all
files, before any point is read for the other stages: these already use them.
During that time the progress stays at 0.

Without `embedded` the index of `a.laz` is `a.lax` in the same directory, and
the file itself is not touched. **With `embedded` your LAZ files are replaced**,
each by a copy with the index at its end, once that copy is complete; its points
and its header stay as they are. There must be room on the disk for the copies
of the files in work, up to two for each thread. A copy has the mode of the old
file, but not its owner nor its hard links. A run that fails or is stopped
leaves every file whole, with an index or without. **No other program may write
these files during the run**: one that changed is found and left as it is, and
the run ends, but not when the change comes in the very moment in which the copy
takes the name of the file.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles"},
    {"algoname": "reader"},
    {"algoname": "write_lax"}
  ]
}
```

These are refused before anything is written: files on a server; COPC files and
EPT datasets, which have an index of their own; `a.las` beside `a.laz`, also
with `embedded`, since `a.lax` would be read for both; and `embedded` with
`overwrite` for a file that has a `.lax` beside it, which every program would
read first: delete it before.

When a run ends with the error that an index is not that of its file, or warns
that one is not used, `"overwrite": true` puts it right, or the warning says to
delete what is in the way.

Unlike lasR: COPC files are refused and not passed over, and a LAZ file is never
changed in its place.

## Running a pipeline

```text
lasrust plan pipeline.json [options] [--json]
lasrust run pipeline.json [options]
```

`lasrust plan` makes every check of a run and prints its chunks, the attributes
that are decoded, and estimates of points, bytes and memory, and of the room that
rasters and COPC files take in scratch files on the disk while the run goes on.
What is held for the whole run, such as the raster of a run, stands apart from
the memory of a chunk: both are there at once. It reads no point and writes no
file. `lasrust info tiles/` prints what the headers of the sources say. `run` and
`plan` take these options:

| Option | Default | Meaning |
|---|---|---|
| `--threads N` | what the pipeline says | Threads that compute; 0 for all that there are |
| `--memory SIZE` | 60 % of what is free | The memory that the run plans with, for the whole program, such as `16G`; suffixes `K`, `M`, `G` and `T`, at least `1M` |
| `--io-concurrency N` | 64 | The most requests in flight to servers, 1 to 1024 |
| `--temp-dir DIR` | beside the outputs | The directory of scratch files |
| `--allow-missing` | off | Leaves out, with a warning, parts of COPC files and EPT datasets that are missing or damaged |
| `--keep-going` | off | Goes on after a chunk that failed. A file that cannot be written ends the run, that of a chunk too; the files that are there stay |
| `--keep-partial` | off | Keeps incomplete outputs after a failure |
| `--checkpoint FILE` | what the pipeline says | Notes in this file which chunks are done, so that the run can [go on after a stop](#going-on-after-a-stop) |
| `--resume` | what the pipeline says | Goes on with that file |
| `--report FILE` | none | Writes a report of the run, as JSON |
| `--result FILE` | standard output | Writes the result to a file |
| `--progress`, `--no-progress` | what the pipeline says | Shows the progress or not |

The value of an option follows it, or is joined to it: `--threads=4`.

A program can run a pipeline without the command line, by the
[C interface](c-interface.md), also from Python and other languages that call C.

**Memory.** As many chunks run at once as the budget has room for, by their
estimates. One that is larger than the budget runs alone, with a warning; a
smaller `chunk` helps then, which `independent_files` excludes. A pipeline that
takes rasters from files and reads no point is cut into small enough squares
without being asked, unless it has queries, `chunk`, `independent_files`, a
`stop_if`, a file for each chunk or a reader that keeps the first points of each
chunk, such as `head 5`; the files that it writes are the same. `lasrust plan` and
the report give the side of these squares, under `squares` in their JSON. Each
square unpacks the strips that it meets: a raster in compressed strips of several
rows is read faster when it is in tiles instead, or with a larger `--memory`. A
pipeline whose stages all work batch by batch needs little memory whatever the
size of the chunks: `lasrust plan` calls its mode `streaming`.

The budget is not a limit that holds. The program can take more, since the
system's allocator keeps memory that was freed and an estimate can fall short:
up to 463 MiB of 400 in what was measured, for a large raster on one thread. The
smaller the budget, the larger that part can be: a raster of 6,000 by 6,000
cells from a file, written by `write_cog`, took 186 to 218 MiB of 200 on 8
threads, and 141 to 182 of 100 on one. A run that held more says so at its end.
Where a job is stopped at a limit, give a budget well below it.

On Linux with glibc the allocator keeps memory for each thread. When the budget
is small for the number of threads, `lasrust` lets the threads share fewer of its
arenas, which costs 1 to 7 % more CPU time: with 1 GiB from 6 threads on, with 4
GiB from 21. `MALLOC_ARENA_MAX` in the environment sets another number, and
`MALLOC_MMAP_THRESHOLD_=131072` has it keep still less, for 5 to 10 % more CPU
time and in some runs a third. It is what helps on one thread with a very small
budget: the raster above then took 82 to 84 MiB of 100, for some 5 % more CPU
time.

Two stages take memory that is not known before the run. The outlines of
[`hulls`](#hulls) take some 120 to 150 bytes for each side, and with a
`max_edge` just above the distance between the points there is almost one side
for each point; the run says when that takes a chunk beyond its budget. With a
`max_edge` of 0.3 m on 8 million points, which leaves a great many holes, a run
took a quarter to a third more than `lasrust plan` said: take a smaller `chunk` if
memory is short. A compressed raster of [`load_raster`](#load_raster) is
unpacked in strips or tiles, which are kept in an eighth of the memory at most:
one in tiles needs the least.

**The result** is a JSON array with an element for each stage that gives
something, in the order of the pipeline: `focal`, `hulls`, `load_matrix`,
`local_maximum`, `multichm`, `neighborhood_metrics`, `pit_fill`,
`random_walker`, `rasterize`, `region_growing`, `spikefree`, `summarise`, `triangulate`, `write_cog` and
`write_las`. One that writes files gives their names, and nothing without an
`output`. A pipeline without such a stage gives `[]`. Progress, warnings, errors
and the text of `info` go to standard error. Of the warnings the first 1,000 are
printed, those before a run and those during it counted together, and a last
line says how many more there were; `lasrust plan` prints no more either.

[results.md](results.md) describes both documents key by key, for programs that
read them, and has a JSON Schema of each.

**The report** is for a run that others will ask about. It says how the run
went, with its chunks, times, memory and warnings:

```sh
lasrust run pipeline.json --result result.json --report report.json
```

| Member | Holds |
|---|---|
| `outcome` | `completed`; `incomplete`, when a chunk failed in a run with `--keep-going`; `failed`; or `interrupted`, by a signal |
| `error` | Why it failed, else `null` |
| `signal` | The signal that ended it, such as `SIGTERM`, else `null` |
| `lasrust` | The version of the program |
| `stages` | Of each stage the points that came in and went out, and the seconds it took |
| `plan` | The chunks, the buffer, and the estimates beside what was measured |
| `memory`, `threads`, `seconds` | The budget and the peak in bytes, the threads, the time |
| `seconds_syncing` | The time that the run waited for the disk to have its files, which is in that of no stage |
| `io` | Requests, bytes, retries and waits, in total and for each server |
| `failed_chunks`, `skipped_units`, `partial_files` | What `--keep-going`, `--allow-missing` and `--keep-partial` left |
| `new_files` | Of a run that failed or was interrupted: the files that it had written whole and that are there. Those of a chunk that failed are with the chunk in `failed_chunks` alone |
| `outside_bounds` | Points outside the box that the header of their file declares |
| `warnings` | The first 1,000 warnings, and how many more there were |

**The exit status** is

| Status | When |
|---|---|
| 0 | all went well |
| 1 | the run failed, or a chunk of it with `--keep-going`, or the result could not be written |
| 2 | the command line, the pipeline or a source was refused, and nothing was read |
| 130, 143, 129 | Ctrl-C, `SIGTERM` or `SIGHUP` stopped it |
| 152 | it reached the soft limit of the system on its processor time (`ulimit -S -t`) |

Ctrl-C ends a run and leaves no incomplete file, unless `--keep-partial` asks
for them; a second one, half a second later or more, ends the program at once. A
file that grows beyond a limit of the system (`ulimit -f`, which batch systems
set) is an error like a full disk: status 1, and no incomplete file.

A limit on processor time ends a run as cleanly, with status 152, when the soft
limit is lower than the hard one: `ulimit -S -t 3600` sets the soft one alone,
in seconds, and so may a batch system. A plain `ulimit -t` sets both alike, and
Linux then kills the program: there is no message, and incomplete files whose
names end in `.part` stay behind.

On Windows the scratch files are to be seen too while a run goes on, under names
that end in `.part`; the system removes them when the program ends, also when it
is killed.

**Named pipes on macOS.** Now and then the reader of a pipe made with `mkfifo`,
such as that of a `progress_file`, is not told its end: the run has closed the
pipe, the reader has every byte, and still it waits. It is more likely with many
runs at once. This comes from the system, and happens without lasrust too.
`: > PIPE` in a shell, once the run has closed the pipe, opens and closes it
again, which woke the reader each time that it was tried. A file in the place of
the pipe does not have this.

### Going on after a stop

A long run that writes files for each chunk can note which chunks are done, and
go on from there when it was stopped, by a failure, a signal or a power cut. This
one writes a raster for each square:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/", "chunk": 50},
    {"algoname": "reader"},
    {"algoname": "rasterize", "res": 1, "method": "max", "output": "tops/*.tif"}
  ]
}
```

```sh
lasrust run pipeline.json --checkpoint run.ckpt --memory 4G
lasrust run pipeline.json --checkpoint run.ckpt --memory 4G --resume
```

The second command leaves out the chunks that are done, and gives the files and
the result of a run that was never stopped. A chunk of which a file is gone or
has changed runs again, with a warning, and so does one that failed. The report
says how many were done before, under `chunks_done_before` of `plan`; its times
and points are those of the chunks that this run did, and warnings of the
earlier run are not repeated.

The pipeline, its sources, the names of its outputs and the version of `lasrust`
have to be the same, else the run is refused and says what differs. A file is
taken for the same by its size and the time of its last change, one on a server
by what its header says. The number of threads may differ. Where the program
cuts chunks by itself, their size depends on the memory: give `--memory`, as
above. Delete the file to begin anew.

It works when all that a chunk gives is in files of its own, so every output
needs a `*` in its name. A pipeline is refused with `summarise`, `info`, one
file for the whole run, a VRT, or a stage that numbers trees through the run
(`local_maximum`, `multichm`, `region_growing`, `random_walker`,
`neighborhood_metrics`), and so is `--allow-missing`. A process that was killed
can leave files that end in `.part` beside the outputs, which can be deleted.

## What the warnings mean

A warning does not end the run, and the files are written. Most begin with the
number and the name of the stage that they are about, counted from 1 with
`build_catalog`. This table has the words to look for:

| The warning says | Meaning | What helps |
|---|---|---|
| `points that their chunks did not read could change cells of the raster` | A raster of triangles is not certain near the edge of a file or a chunk. Cells with a value lie in triangles larger than the buffer, as across a lake or a wide roof: their heights are between real points, but with another cut they could be others. Cells without one lie most often outside all points, and nothing is wrong | Look at the raster along the edges between tiles, and see below. For a hole or a lake there give a `buffer` wider than it. With a `max_edge` the warning names the `buffer` that settles the cells without a value |
| `triangles can be missing at` | The same for the triangles of `triangulate` and the outlines of `hulls` | The same |
| `is not sure` | The same for the points of a `transform_with`: they have a value, taken from what the chunk had read | The same |
| `without a value` | `transform_with` deleted points for which there was no height, as in the holes that `max_edge` leaves | A larger `max_edge`, or 0 |
| `no point to triangulate` | `transform_with` deleted all points of a chunk, for none in it meets the `filter` of `triangulate` | See whether the files [have ground](#from-points-to-a-terrain-model) |
| `there is no triangle in the whole run` | A stage that takes triangles gets nothing, and a terrain model is empty: most often no point meets the `filter` of `triangulate` | See whether the files [have ground](#from-points-to-a-terrain-model) |
| `there is no cell with a value in the whole run` | The same for a raster of the points | Look at the `filter` |
| `neighbouring cells can both become tops` | The `ws` of a `local_maximum` is too small for the cells of its raster, and one tree can have several tops | A `ws` of three times the `res`, or a smaller `res` |
| `may have nearer neighbours than those that were found` | Points are so sparse that the nearest `k` may lie beyond the buffer | A larger `buffer`; the warning names one when it can |
| `before it decides for each chunk by itself` | The ground or the noise was found chunk by chunk, and the terrain model depends on the cut, by metres in places. No other warning counts these cells | No `chunk`, so that a chunk is as large as a file: [how much it is](#when-the-ground-is-not-classified) |
| `are cut into pieces, on which results depend` | A very large COPC file or EPT dataset is cut further: see [there](#very-large-copc-files-and-ept-datasets) | A `chunk` |
| `the cloth still fell when its steps ended` | Ground is missing: see [`classify_with_csf`](#classify_with_csf) | More `iterations` |
| `the cloth ended where it began` | Ground is missing, for another reason | A larger `time_step` |
| `where lasR looks within the square root of the number` | It is for pipelines that were written for lasR. If yours was not, nothing | Nothing |
| `the points have no CRS` | A GeoJSON file is written, which programs take for longitude and latitude when it has no CRS | [`set_crs`](#set_crs) before the stage, or a `.fgb` or `.gpkg` file |
| `is unknown and is ignored` | A key is misspelt, or belongs to another stage | Look at the table of the stage |
| `has no effect` | A key is there that changes nothing in this pipeline | Remove it |
| `it reads as 0` | A filter or a metric names an attribute that the points do not have | The stage [`info`](#info) lists the names |
| `it runs alone and may exceed the budget` | A chunk needs more than the memory | A `chunk`, or a smaller one, or more `--memory` |
| `chunks that were done and run again` | With `--resume`: files that an earlier run wrote for these chunks have changed or are gone, and are written again | Nothing, unless you changed them on purpose |
| `the process held up to` | The run took more memory than its budget. The files are right | Fewer `--threads`, or a larger `--memory` if the machine has it |
| `begin anew each week` | The files of a [`keep_latest`](#keep_latest) have times that start at 0 each week, so that the later flight can have the earlier times | Files with standard GPS time, or an attribute that numbers the flights in `use_attribute` |
| `have no adjusted standard GPS times` or `have a first point without a GPS time` | A [`write_vpc`](#write_vpc) with `use_gpstime` lists files with the date of their header | Nothing |
| `are taken for the same, as PROJ does` | A [`transform_crs`](#transform_crs) goes from a datum such as NAD83 to one such as WGS 84, and the points can be off by a metre or two | A CRS on the datum of the points, such as EPSG:26917 rather than 32617 |
| `go by the parameters of the CRS` | The same between other datums, right to some metres | The same, or a program with grids for a place to the centimetre |
| `outside the area of one of the two CRS` | A `transform_crs` deleted points for which the new CRS has no place: most often the files name a wrong CRS | A [`set_crs`](#set_crs) with the right one before it |
| `does not say what they are` | After a `transform_crs` the files do not name what the heights are above. The heights are as they were | Nothing, or a `wkt` with a vertical part |
| `nothing is converted` | A raster and the points have different CRS | Bring one to that of the other with another program |
| `are read and unpacked again` | A compressed raster of `load_raster` does not fit in its part of the memory. The result is right, but takes longer | The `--memory` that the warning names |
| `it seems to be cut short, as by a broken download` | The LAZ file is damaged | Fetch it again |
| `without it a query decodes the whole file` | The `.lax` index does not fit its file. The result is right, but takes longer | [`write_lax`](#write_lax) with `overwrite` |

**A terrain model by files** often gives the first of these, and a
`transform_with` after it that of points that are not sure. Whether to worry
goes by where the cells are. Four real tiles side by side, 455 m by 455 m
together, with the ground that they came with, gave 145 cells with a value and
4,825 without one, of 200,000. With all points in the buffer 39 of the 145
changed by more than 5 cm, half of them by less than 40 cm and the most by 1.3
m, and 468 of the 4,825 got a value; the others lie beyond the ground points at
the outer edge.

- A small number along the edges is no reason to run again.
- For a lake, a quarry or a wide roof across an edge give a `buffer` wider than
  it. A tile with a lake, in squares of 143 m, with the points of ground and
  water, had 64 cells that were wrong by more than 5 cm, 9 with a `buffer` of 40
  and none with 80.
- The numbers do not go to 0. On the four tiles a `buffer` of 40 left 179 and
  4,781 cells in the warning, and 6 wrong ones in place of 39: a cell that gets
  a value moves from the second number to the first. When the `buffer` is wider
  than the gaps, stop.
- All this is for a ground that the files came with. When it is found in the
  same run, [far more cells](#when-the-ground-is-not-classified) depend on the
  cut, and these numbers say nothing about them.

## From R or Python

The [Python package](python.md) of lasrust has a function for each stage, with the
names and the defaults of lasR's Python module. What follows is about lasR's own functions.

The JSON of this reference is the format that lasR writes, for each run. In R
its own function for that, which is not part of its documented interface, writes
it without a run:

```text
pipeline <- reader() + classify_with_sor() + delete_noise() + dtm(1, ofile = "dtm.tif")
json <- lasR:::.APIOPERATIONS$generate_json(pipeline, "tiles/",
                                            list(ncores = 4, chunk = 500))
file.copy(json, "pipeline.json", overwrite = TRUE)
```

In Python, `pipeline.set_files(["tiles/"])` and
`pipeline.write_json("pipeline.json")` do the same.

- Name every file that you want. The functions of lasR put a file without a name
  into the temporary directory of R, and that path is then in the JSON.
- The result is JSON with the names of the files, where `exec()` gives R
  objects.
- A default in this reference is that of a key that the JSON does not have. The
  functions of lasR write nearly every key, some with another value:

| Function | Writes | Default here |
|---|---|---|
| `classify_with_sor()` | `k` 8, `m` 6 | 10, 3 |
| `classify_with_ptd()` in R | `res` 10, `distance` 2, `filter` `Classification %out% 7 18` | 50, 1, none |
| `classify_with_ptd()` in Python | `res` 10, `distance` 3, `angle` 20 | 50, 1, 30 |
| `filter_with_grid()` | `operator` `min` | `max` |
| `sampling_poisson()` in R | `shuffle_size` 0, the order of the files | 10000, a random order |
| `spikefree()` | `res` 0.5, `freeze_distance` 1 | 1, 0.5 |

`classify_with_csf()` does not write its `rigidness`, so that lasR always takes
1: add the key by hand for another.

The R package has 94 functions. These 34 give the stage of their name, which is
described below or listed as [not here](#stages-of-lasr-that-are-not-here):
`add_rgb`, `callback`, `classify_with_csf`, `classify_with_ipf`,
`classify_with_ivf`, `classify_with_ptd`, `classify_with_sor`, `edit_attribute`,
`focal`, `hulls`, `info`, `load_matrix`, `load_raster`, `local_maximum`,
`pit_fill`, `rasterize`, `reader`, `region_growing`, `remove_attribute`,
`remove_attributes`, `remove_rgb`, `sampling_pixel`, `sampling_poisson`,
`sampling_voxel`, `set_crs`, `spikefree`, `summarise`, `transform_with`,
`triangulate`, `write_cog`, `write_las`, `write_lax`, `write_pcd` and
`write_vpc`.

The other 60:

| In lasR | Here |
|---|---|
| `exec`, `set_exec_options`, `unset_exec_option` | [`build_catalog`](#the-sources) and [`processing`](#processing) |
| `sequential`, `concurrent_points`, `concurrent_files`, `nested`, `ncores`, `half_cores`, `set_parallel_strategy`, `unset_parallel_strategy`, `get_parallel_strategy`, `has_omp_support` | `ncores` and `strategy` of [`processing`](#processing) |
| `reader_las`, `reader_coverage`, `reader_circles`, `reader_rectangles`, `reader_las_coverage`, `reader_las_circles`, `reader_las_rectangles`, `reader_polygons` of the fork | [`reader`](#reader); `depth = 3` is `"-depth 3"` in its `filter` |
| `keep_first`, `keep_class`, `keep_ground`, `keep_ground_and_water`, `keep_noise`, `keep_z_above`, `keep_z_below`, `keep_z_between`, `drop_first`, `drop_class`, `drop_ground`, `drop_noise`, `drop_z_above`, `drop_z_below`, `drop_z_between` | [Conditions](#filters), such as `ReturnNumber == 1` and `Classification %out% 7 18` |
| `drop_duplicates` | Refused |
| `delete_points`, `delete_noise`, `delete_ground` | [`filter`](#filter) |
| `filter_with_grid` | [`filter_grid`](#filter_grid) |
| `add_extrabytes` | [`add_attribute`](#add_attribute) |
| `keep_attributes` | [`keep_attributes`](#keep_attributes), which lasR writes as `remove_attributes` with `keep` |
| `sort_points` | [`sort`](#sort) |
| `stop_if_outside` | [`stop_if`](#stop_if) |
| `dtm` | [`triangulate`](#triangulate) and [`rasterize`](#rasterize) with `connect` |
| `dsm`, `chm` | [`rasterize`](#rasterize) with the `method` `max`; with `tin = TRUE` as `dtm`, of the first returns |
| `normalize` | [`triangulate`](#triangulate) and [`transform_with`](#transform_with) |
| `hag` | [`triangulate`](#triangulate), [`add_attribute`](#add_attribute) and [`transform_with`](#transform_with) |
| `write_copc` | [`write_las`](#write_las) to a `.copc.laz` file |
| `local_maximum_raster` | [`local_maximum`](#local_maximum) with `connect` |
| `geometry_features` | [`svd`](#svd) |
| `temptif`, `templas`, `templaz`, `temppcd`, `tempgpkg`, `tempshp` | None: name the file |
| `read_cloud`, `install_cmd_tools` | None: they serve R alone |

## Stages of lasR that are not here

A pipeline with one of these is refused before anything is read, with a message
that names the stage.

| Stages | State |
|---|---|
| `write_pcd` | left to a later version |
| `aggregate`, and the readers of R objects | not planned: they run R code, or read what is in the memory of R |

## Differences from lasR

Most of a pipeline gives what lasR gives, which continuous integration checks.
What a user can notice, beside the "Unlike lasR" of the stages:

- A point on the edge between two chunks or two tiles is counted once, not
  twice, except in rasters with [a file for each chunk](#rasterize).
- An error in the pipeline, a missing source or a wrong value is told before
  anything is read. Text after the number of a condition, such as `Z > 5m`, is
  an error.
- A missing tile or a damaged page of an EPT dataset ends the run, unless
  `--allow-missing` is given. lasR goes on with a hole.
- The files of a directory are read in the order of their names on every
  machine.
- No `.lax` file is written beside the sources, unless the pipeline has a
  `write_lax`. One that is there is used.
- LAS 1.5 is refused.
- A file that is given twice is refused, not read twice.
- `skew`, `kurt` and `mode` can differ from lasR's in cases where lasR's depend
  on rounding or on the order of its tables.

The whole list, with the reasons, is in [section
12](spec.md#12-intentional-deviations-from-lasr) of the specification.
