# What a run gives back

`lasr run` gives two JSON documents, for programs that call it: the *result*,
which holds what the stages return, and the *report*, which says how the run
went. This page describes both. Their JSON Schemas are
[result.schema.json](schemas/result.schema.json) and
[report.schema.json](schemas/report.schema.json); the tests hold what the
program writes against them. A program that has lasr-rs inside gives its options
as JSON and can take the events of a run so:
[options.schema.json](schemas/options.schema.json) and
[event.schema.json](schemas/event.schema.json).

How to run a pipeline is in [pipelines.md](pipelines.md#running-a-pipeline).

## What stays the same

The keys that are described here stay, with their types and their meanings.
New ones may come at any time, and so may new stages: **a program that reads
these documents must pass over a key that it does not know.** The schemas allow
such keys, but for an element of the result, which has one key alone.

If a key of the report is taken away or changes, the number in its `format` goes
up. The result has no such number, since it has the form that lasR gives it.

The texts of errors and warnings are for people and can change.

## The result

It is written to standard output, or to the file of `--result`, when the run went
through its chunks: also when some failed under `--keep-going`. Of a run that
fails or is interrupted there is none.

It is an array with one element for each stage that returns something, in the
order of the pipeline. An element is an object with one key, lasR's internal name
of the stage; `load_matrix` alone gives its matrix without a name. Two stages of
one kind give two elements with the same key. A stage that wrote no file has no
element, so a program should count on the names and not on the places.

```json
[
  {
    "rasterize": [
      "out/west.tif",
      "out/east.tif"
    ]
  },
  {
    "summary": {
      "area": 9801.0,
      "...": "..."
    }
  }
]
```

| Stage | Key | Value |
|---|---|---|
| `write_las`, `rasterize`, `spikefree`, `focal`, `pit_fill` | the name of the stage | The files written, in the order of the chunks. For an output that ends in `.vrt` the VRT alone |
| `summarise` | `summary` | An object, below |
| `load_matrix` | none | The matrix: four rows of four numbers |
| all others | | No element |

Names of files are as the pipeline gives them, with `*` and the like filled in.

The object of `summarise`:

| Key | Type | Holds |
|---|---|---|
| `npoints` | integer | The points |
| `nsingle` | integer | Those that are the only return of their pulse |
| `nwithheld`, `nsynthetic` | integer | Those with the flag |
| `npoints_per_return`, `npoints_per_class` | array of pairs | A return number or a class, and its points: `[[1, 26899], [2, 3202]]`. Only those that have points |
| `z_histogram`, `i_histogram` | array of objects | `bin` and `count` of each bin of Z or of the intensity that holds points. A bin begins at `bin` times the width that the stage has for it, `zwbin` or `iwbin` |
| `crs` | object | `epsg`, 0 when it is not known, and `wkt`, empty when it is not known |
| `area` | number | The area that was processed, in square units of the CRS |
| `density`, `pulse_density` | number | Points and first returns for each unit of area, 0 without area |
| `metrics` | object | Only of a stage with metrics: by the name of each metric an array with one value for each chunk, `null` where it has none |

An `area` or a density that is not finite is written as `null`.

## The report

`--report FILE` writes it, however the run ends once its plan was begun. A
pipeline that cannot be read has none; then the exit status is 2 and standard
error says why.

| Key | Type | Holds |
|---|---|---|
| `format` | integer | The number of this form: 1 |
| `lasr_rs` | string | The version of the program |
| `outcome` | string | `completed`; `incomplete`, when chunks failed under `--keep-going`; `failed`; or `interrupted`, by a signal |
| `error` | string or null | Why it failed |
| `seconds` | number | The time that the run took |
| `seconds_syncing` | number | The time that the run waited for the disk to have its outputs, that of chunks side by side added up. It is in the `seconds` of no stage |
| `threads` | integer | The threads that computed |
| `memory` | object | `budget`, and `peak`, which is `null` where the system does not tell it, in bytes |
| `plan` | object | Below |
| `stages` | array | Of each stage `number`, from 1, `stage`, its name, `seconds`, `points_in` and `points_out`. Points are those of the chunks that did not fail; the seconds of all threads are added |
| `io` | object | Below |
| `failed_chunks` | list | `index` of the chunk, from 0, its `name`, the `error`, and the `files` that it had written whole |
| `skipped_units` | object | Parts of COPC files and EPT datasets that `--allow-missing` left out: `pages` and `tiles`, each a list of `location`, `key`, `points`, `null` when it is not known, and `reason`. `other_points` of `tiles` are the points of the tiles that are not listed |
| `outside_bounds` | list | Files with points outside the box that their header declares: `location`, `points`, and `without_owner`, those that belong to no chunk and were left out. `points` and `without_owner` beside the list are the sums |
| `warnings` | list | Every warning |
| `partial_files` | list | Incomplete files that `--keep-partial` kept |
| `new_files` | list | Of a run that failed or was interrupted: the outputs that it had written whole by then, which are there and in no result |

A *list* is an object with `listed`, an array with the first 1,000 entries, and
`others`, the number of those that are left out.

`plan` holds the number of `chunks`; `streaming`, whether points went through
batch by batch; the `buffer` around a chunk, in units of the CRS; and what was
`estimated` before the run beside what was `measured`, each with

| Key | Holds |
|---|---|
| `points_decoded` | The points that were read |
| `points_kept` | Those of them in a chunk or its buffer |
| `bytes` | The bytes read |
| `chunk_memory` | The memory of the largest chunk, in bytes |

Any of these is `null` when it is not known: the bytes of a source on the disk,
and always the measured memory of a chunk.

`io` counts the requests to servers. It has a `total`, `hosts`, an object with the
same by the name of each server, up to 1,000, and `other_hosts`, the number of
the others. Total and server have the `connections` that were opened, and one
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
