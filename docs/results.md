# What a run gives back

`lasrust run` gives two JSON documents, for programs that call it: the *result*,
which holds what the stages return, and the *report*, which says how the run
went. This page describes both. Their JSON Schemas are
[result.schema.json](schemas/result.schema.json) and
[report.schema.json](schemas/report.schema.json); the tests hold what the
program writes against them. A program that has lasrust inside gives its options
as JSON and can take the events of a run so:
[options.schema.json](schemas/options.schema.json) and
[event.schema.json](schemas/event.schema.json), and asks of a pipeline what it
makes [before a run](#what-a-pipeline-says-before-a-run).

How to run a pipeline is in [pipelines.md](pipelines.md#running-a-pipeline).

## What stays the same

One rule holds for both documents, that of the versions of lasrust: within a
major version, and before 1.0 within a minor one, the keys that are described
here keep their names, their types and their meanings. What the report
*measures* is the exception: its numbers of times, memory, requests and points
say how a version works, and what is counted may change with any.

New keys may come at any time, and so may new stages, new shapes of an element
of the result, and new values of words such as `outcome`. **A program that reads
these documents passes over a key that it does not know and accepts a value that
it does not know.** The schemas say what this version writes.

`format` is the number of the form of the report alone, and goes up with a
break. The result has no such key, since it has the form that lasR gives it. It
only gains keys and stages; another form of it would come by an option of its
own, never by default.

Neither document ever has `NaN` or `Infinity`, which are no JSON: `null` stands
where a number is not finite. Some parsers take these words all the same, as
Python's `json` does unless it is told otherwise, so to accept one from here is
to accept a defect.

Integers can be larger than 2^53, up to 2^64 - 1, such as a `bin` of very narrow
bins: R and JavaScript, which read a number as a double, then round them. A name
that is not UTF-8 is shown with U+FFFD for what is not. The file that a run
writes has that very name, while the `location` of such a source opens nothing.

The texts of errors, warnings and events are for people and can change with any
version, and so can the order of the warnings. So can the order of the keys in
an object, which has no meaning in JSON; the order of a list has one where it is
described here. All this holds for the plan, the events and [what a pipeline
says](#what-a-pipeline-says-before-a-run) too.

## The result

It is written to standard output, or to the file of `--result`, when the run
went through its chunks: also when some failed under `--keep-going`. Of a run
that fails or is interrupted there is none.

It is an array with one element for each stage that returns something, in the
order of the pipeline. There are three kinds of element: a list of files, the
summary of `summarise` and a matrix. The first two are an object with one key,
lasR's internal name of the stage; `load_matrix` alone gives its matrix without
a name. Two stages of one kind give two elements with the same key. A stage that
wrote no file has no element, so a program should count on the names and not on
the places.

| Stage | Key | Value |
|---|---|---|
| `write_las`, for LAS, LAZ and COPC | `write_las` | [Files](#files) |
| `rasterize`, `spikefree`, `focal`, `pit_fill`, `region_growing`, `random_walker` | the name of the stage | Files, those of rasters |
| `write_cog` | `write_cog` | Files: the one that it wrote |
| `local_maximum`, `multichm`, `neighborhood_metrics`, `hulls`, `triangulate` | the name of the stage | Files, GeoJSON, FlatGeobuf or GeoPackage |
| `write_vpc` | `write_vpc` | Files: the one that it wrote |
| `summarise` | `summary` | [A summary](#a-summary) |
| `load_matrix` | none | [A matrix](#a-matrix) |
| `callback` | `callback` | `null`; in Python [what the function returned](python.md#the-points-in-python) for each chunk |
| all others | | No element |

A stage of the second and the fourth row without an `output` writes no file and
has no element.

The examples here run on two small tiles, `tiles/west.las` and
`tiles/east.las`. The result is laid out with a value on each line; here it is
closer.

### Files

An array of the names of the files that the stage wrote, as the pipeline gives
them, with `*` and the like filled in. One file for the run is an array of one.

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "rasterize", "res": 20, "method": "max", "output": "chm/*.tif"},
    {"algoname": "write_las", "filter": "Classification == 2", "output": "ground.laz"}
  ]
}
```

gives

```json
[
  {"rasterize": ["chm/east.tif", "chm/west.tif"]},
  {"write_las": ["ground.laz"]}
]
```

- Files for each chunk stand in the order of the chunks, whatever the order in
  which they were done.
- For an output that ends in `.vrt` there is the VRT alone, not the rasters that
  it is made of.
- A chunk without points has a raster without data and a vector file without
  features, and both are listed. It has no LAS file.
- The files of a chunk that failed under `--keep-going` are not listed, also
  those that were whole: the report has them.

Trees are files too, the tops in a vector file and the crowns in a raster, and so
is the outline of what was covered:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "set_crs", "epsg": 26917},
    {"algoname": "rasterize", "uid": "chm", "res": 5, "method": "max"},
    {"algoname": "local_maximum", "connect": "chm", "uid": "tops", "ws": 15,
     "min_height": 2, "output": "tops.geojson"},
    {"algoname": "region_growing", "connect1": "chm", "connect2": "tops",
     "output": "crowns.tif"},
    {"algoname": "hulls", "output": "covered.fgb"}
  ]
}
```

gives

```json
[
  {"local_maximum": ["tops.geojson"]},
  {"region_growing": ["crowns.tif"]},
  {"hulls": ["covered.fgb"]}
]
```

The `rasterize` has no `output` here, and no element.

### A matrix

Four rows of four numbers, as `load_matrix` was given them:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "tiles/"},
    {"algoname": "reader"},
    {"algoname": "load_matrix", "uid": "up",
     "matrix": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 100, 0, 0, 0, 1]},
    {"algoname": "transform_with", "connect": "up"}
  ]
}
```

gives

```json
[
  [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 100.0],
    [0.0, 0.0, 0.0, 1.0]
  ]
]
```

### A summary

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

gives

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

The object of `summarise`:

| Key | Type | Holds |
|---|---|---|
| `npoints` | integer | The points |
| `nsingle` | integer | Those that are the only return of their pulse |
| `nwithheld`, `nsynthetic` | integer | Those with the flag |
| `npoints_per_return`, `npoints_per_class` | array of pairs | A return number or a class, and its points: `[[1, 26899], [2, 3202]]`. Only those that have points |
| `z_histogram`, `i_histogram` | array of objects | `bin` and `count` of each bin of Z or of the intensity that holds points. A bin begins at `bin` times the width that the stage has for it, `zwbin` or `iwbin` |
| `crs` | object | `epsg`, 0 when it is not known, and `wkt`, empty when it is not known |
| `area` | number | The area that was processed, in square units of the CRS: of every chunk that was begun, those that failed or were left without points too, and not of those that a `stop_if` ended |
| `density`, `pulse_density` | number | Points and first returns for each unit of area, 0 without area |
| `metrics` | object | Only of a stage with metrics: by the name of each metric an array with one value for each chunk that is in the `area`, `null` where it has none; `count` is 0 there |

An `area` or a density that is not finite is written as `null`.

### Where it differs from lasR's

The form is that of lasR 0.23: what reads lasR's JSON reads this. These values
differ, each for a reason that [section
12](spec.md#12-intentional-deviations-from-lasr) of the specification gives under
its number:

- **Files of chunks without points** have their names here. lasR lists as many
  names as there are chunks with points, not always the right ones, and empty
  texts for the others (V34).
- **An `output` of a stage that writes nothing**, such as `filter`, gives a
  warning and no element. lasR lists a file that it never wrote (V144).
- **Vector files** are `.geojson`, `.fgb` or `.gpkg`, never the `.shp` of lasR.
  Any other extension is refused before the run (IO-61).
- **The trees in a `.geojson` file** have their number as the attribute `id` too,
  the last one, and not only as the `id` of the feature: a column more in the
  files of `local_maximum` and `neighborhood_metrics` (V475).
- **`metrics` when no chunk counts** has an empty array for each metric, and is
  `null` in lasR (V148). A metric that is asked for twice has its values once, and
  is `null` in lasR (V145).
- **`wkt` of a CRS that is known by its code alone** is the text that lasrust has
  for the code, or empty, where lasR has GDAL's (V30).
- **The numbers of points** of `summary` count a point on the edge of two chunks
  once, and lasR twice (V1, V13).

lasR writes no report. Its R package makes more of the result than the JSON
holds: it names a matrix, and gives a histogram its edges. A program takes the
widths of the bins and the `uid` from the pipeline.

## The report

`--report FILE` writes it, however the run ends once its plan is made:

| The run | Exit status | Result | `outcome` | `error` | `signal` |
|---|---|---|---|---|---|
| did all | 0 | yes | `completed` | `null` | `null` |
| did all, but its result could not be written | 1 | no, or a part of it | `completed` | `null` | `null` |
| lost chunks, under `--keep-going` | 1 | yes, without them | `incomplete` | `null` | `null` |
| failed | 1 | no | `failed` | a text | `null` |
| was ended by a signal | 130, 143, 129, 152 | no | `interrupted` | `null` | its name |
| did all, and a signal came while the result was being printed, or written to a pipe or a device | 130, 143, 129, 152 | no, or a part of it | `completed` | `null` | `null` |
| was stopped by the program that has lasrust inside | | no | `interrupted` | `null` | `null` |
| was refused, or ended before its plan was made | 2, or that of the signal | no | no report | | |

A pipeline that cannot be read is refused, and so is a source that is missing;
standard error says why. The files that an earlier run wrote to the names of
`--report` and `--result` stay there as they were. **So a program looks at the
exit status first**, and reads the files after that. When the file of `--result`
cannot be written, a warning in the report names it.

After a signal no report goes to a pipe or a device, but one that goes to a file
is written. A second Ctrl-C, half a second or more after the first signal, ends
the program at once, and then there may be no report at all.

| Key | Type | Holds |
|---|---|---|
| `format` | integer | The number of this form: 1 |
| `lasrust` | string | The version of the program |
| `outcome` | string | `completed`, `incomplete`, `failed` or `interrupted`, as in the table above |
| `error` | string or null | Why it failed: a text when the `outcome` is `failed`, and only then |
| `signal` | string or null | The signal that ended the run: `SIGINT`, which is Ctrl-C, on Windows too; `SIGTERM`; `SIGHUP`; or `SIGXCPU`, the soft limit on processor time |
| `seconds` | number | The time that the run took |
| `seconds_syncing` | number | The time that the run waited for the disk to have its outputs, that of chunks side by side added up. It is in the `seconds` of no stage |
| `threads` | integer | The threads that computed |
| `memory` | object | `budget`, and `peak`, the most that the process held in physical memory during the run, `null` where the system does not tell it, in bytes. It is of the whole process: in a program with several runs at once each has what all of them and the program held together, and where the process held more before the run, `peak` is the highest of what was seen every 50 ms |
| `plan` | object | Below |
| `stages` | array | Of each stage `number`, its place in the pipeline, from 1 and with `build_catalog`, so that the reader after one is 2, `stage`, its name, `seconds`, `points_in` and `points_out`. Points are those of the chunks that did not fail, but for the `points_in` of the reader, which counts what it read, for failed chunks too; the seconds of all threads are added |
| `io` | object | Below |
| `failed_chunks` | list | `index` of the chunk, from 0, its `name`, the `error`, and the `files` that it had written whole, which are there and are named nowhere else |
| `skipped_units` | object | Parts of COPC files and EPT datasets that `--allow-missing` left out: `pages` and `tiles`, each a list of `location`, `key`, `points`, `null` when it is not known, and `reason`. `other_points` of `tiles` are the points of the tiles that are not listed |
| `outside_bounds` | list | Files with points outside the box that their header declares: `location`, `points`, and `without_owner`, those that belong to no chunk and were left out. `points` and `without_owner` beside the list are the sums |
| `warnings` | list | Every warning |
| `partial_files` | list | Incomplete files that `--keep-partial` kept |
| `new_files` | list | Of a run that failed or was interrupted: every other output that it had written whole by then, and that is there under its name, those of chunks first and in the order of these. The files of a chunk that failed are with it in `failed_chunks` alone. Empty with the outcomes `completed` and `incomplete`, where the result names them |

A *list* is an object with `listed`, an array with the first 1,000 entries, and
`others`, the number of those that are left out.

`plan` holds the number of `chunks`; `chunks_done_before`, those of them that an
earlier run had done and noted in the checkpoint, of which nothing else in the
report tells; `streaming`, whether points went through
batch by batch; the `buffer` around a chunk, in units of the CRS;
`buffer_of_pieces`, that of the pieces of the files that `independent_files` runs
alone, of points of their own file, `null` when none was split; `squares`, the
side of the squares that a run which reads no points cut its chunks into, since
their cells took too much memory, in units of the CRS, else `null`; and what was
`estimated` before the run beside what was `measured`, each with

| Key | Holds |
|---|---|
| `points_decoded` | The points that were read |
| `points_kept` | Those of them in a chunk or its buffer, those of buffers for each chunk again, so that they can be more than the sources have |
| `bytes` | The bytes read |
| `chunk_memory` | The memory of the largest chunk, in bytes |

Any of these is `null` when it is not known: the bytes of a source on the disk,
and always the measured memory of a chunk.

`io` counts the requests to servers. It has a `total`, `hosts`, an object with
the same by the name of each server, up to 1,000, and `other_hosts`, the number
of the others. Total and server have the `connections` that were opened, and one
object for `metadata`, such as headers and pages, and one for `points`:

| Key | Holds |
|---|---|
| `requests`, `bytes` | The requests sent, repeated ones too, and the bytes received |
| `retries` | Requests sent again after a failure |
| `throttled` | Answers 429 and 503, by which a server says that it is asked too much |
| `refetched` | Parts that were fetched again since there was no room to keep them |
| `stopped` | Requests that were stopped, and made again later, since more had arrived than there was room for |
| `seconds_waiting` | The time that requests waited before they were sent, that of all requests added |

A report holds no user name, password or signature of a URL.

The report of the run above that made a [summary](#a-summary), of two files on
the disk:

```json
{
  "format": 1,
  "lasrust": "0.3.0",
  "outcome": "completed",
  "error": null,
  "signal": null,
  "seconds": 0.034,
  "seconds_syncing": 0.0,
  "threads": 1,
  "memory": {"budget": 4294967296, "peak": 25571328},
  "plan": {
    "chunks": 2,
    "chunks_done_before": 0,
    "streaming": false,
    "buffer": 0.0,
    "buffer_of_pieces": null,
    "squares": null,
    "estimated": {
      "points_decoded": 225, "points_kept": 225,
      "bytes": 6300, "chunk_memory": 9055
    },
    "measured": {
      "points_decoded": 225, "points_kept": 225,
      "bytes": null, "chunk_memory": null
    }
  },
  "stages": [
    {"number": 2, "stage": "reader", "seconds": 0.0,
     "points_in": 225, "points_out": 225},
    {"number": 3, "stage": "summarise", "seconds": 0.001,
     "points_in": 225, "points_out": 225}
  ],
  "io": {
    "total": {
      "connections": 0,
      "metadata": {
        "requests": 0, "bytes": 0, "retries": 0, "throttled": 0, "refetched": 0,
        "stopped": 0, "seconds_waiting": 0.0
      },
      "points": {
        "requests": 0, "bytes": 0, "retries": 0, "throttled": 0, "refetched": 0,
        "stopped": 0, "seconds_waiting": 0.0
      }
    },
    "hosts": {},
    "other_hosts": 0
  },
  "failed_chunks": {"listed": [], "others": 0},
  "skipped_units": {
    "pages": {"listed": [], "others": 0},
    "tiles": {"listed": [], "others": 0, "other_points": 0}
  },
  "outside_bounds": {"listed": [], "others": 0, "points": 0, "without_owner": 0},
  "warnings": {"listed": [], "others": 0},
  "partial_files": {"listed": [], "others": 0},
  "new_files": {"listed": [], "others": 0}
}
```

### What a stopped run can leave for a while

A program that has lasrust inside goes on after a run that it stopped, and a run
that reads from a server can leave something there for a while:

- a thread that looks up a name or opens a connection, for up to 20 s;
- on Windows also a thread, its connection and what came of the body for each
  request in flight whose server is silent, 64 at most, for up to 30 s. A read
  there cannot be interrupted from another thread; on Linux and macOS it can.

These are the times with the default timeouts. The run waits for such threads at
its end, a second at most. They write no file, and the next run can start beside
them. The program `lasrust` ends without waiting for them.

## What a pipeline says before a run

A program that has lasrust inside can ask it of a pipeline without a run, and
without a look at a file that the pipeline names (`Pipeline::to_json`). It is
one JSON object, by [pipeline.schema.json](schemas/pipeline.schema.json):

| Key | Type | Holds |
|---|---|---|
| `stages` | array | Of each stage, but for `build_catalog`: `number`, its place, and `stage`, its name, both as in the report; `uid`, that of the text or one that was made; `makes`, below; `output`, whether it writes that to files; and `result_key`, the key of its element in the result, `null` when it has none and for a matrix |
| `needs` | object | `reads_points`, whether a run reads points and not headers alone; `streams`, whether it takes them batch by batch; and `buffer`, around each chunk, in units of the coordinates |
| `warnings` | array | What was passed over in the text, such as keys that no stage has |
| `progress` | boolean | Whether the pipeline asks for progress to be shown |

`makes` is `nothing`, `text`, `summary`, `matrix`, `triangulation`, `trees`,
`features`, `raster` or `points`; `features` are those that no later stage
takes, such as outlines, or trees with metrics. The `buffer` is an estimate
where the files have a say: a length in metres is taken as if the coordinates
were metres, and the cells of a raster that is loaded, whose size only its file
has, count as nothing. That of the plan is the true one.

The rule of [what stays the same](#what-stays-the-same) holds here too. **Every
object in it may get more keys, and `makes` more words**, as stages come that
make other things: a program passes over a key that it does not know, and
takes a word that it does not know as something that it has no use for.
