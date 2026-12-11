# Corpus of lasR pipelines

Pipelines for the phase 2 stages of the specification (sections 8 and 8.1),
in lasR's JSON, made by lasR itself (plan 2.4, work package P0-2). They serve
the conformance tests of VF-2 and the check of decision D8
([check_keys.py](../../tools/reference/check_keys.py)).

Each case is two files:

- `<id>.R`, which builds the pipeline with lasR's R functions;
- `<id>.json`, the JSON lasR writes for it, generated: do not edit.

[index.json](index.json) lists the cases with the text of their headers. It is
generated too.

## Writing a case

A case is a small R file evaluated in an environment whose parent is lasR's
namespace, so lasR's functions are called by name, exported or not (for
example `stop_if_chunk_id_below`). It sets three variables, as they would be
given to `lasR::exec(pipeline, on, with)`:

```r
# summarise on Example.las, one LAS 1.2 file of format 1, by file.
#
# Covers: reader by file, summarise without metrics (ST-3)
# Golden: yes
pipeline <- reader() + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
```

`with$ncores` is required: lasR's default depends on the machine. Three
helpers give paths:

| Helper | Path under | Placeholder in the JSON |
|---|---|---|
| `fixture(...)` | `tests/data` of the repository | `@TESTDATA@` |
| `large(...)` | the data directory, `LASR_RS_DATA` | `@DATA@` |
| `out(...)` | the output directory of the case | `@OUT@` |

The header is a comment block: a description, then lines `Key: value`, a
value continuing on the next comment lines:

- `Covers:` the requirements of the specification the case exercises;
- `Golden: yes` when `tools/reference/golden.py` makes golden files of it;
- `Expect: error` or `Expect: crash` when lasR is expected to fail (default
  `ok`);
- `Shows:` what lasR did that the specification describes otherwise or not
  at all, as observed when the case was added.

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
- `@OUT@` by an empty directory made for the case, where its outputs go.

A placeholder only ever starts a JSON string. lasR's own name templates
(`*`, `{CHUNKNAME}`, `{XCENTER}` and the like) are left as they are.

lasR gives every stage a random `uid`. A new generation that differs from the
committed JSON only by its uids leaves the committed file as it is, so that
regenerating changes nothing when nothing changed.

## What the corpus covers

78 cases, of which 75 have golden files:

- the reader in its three forms (`reader_*`, `summarise_*`): by file, by grid
  (`chunk`), by query with circles and rectangles; LAS, LAZ with LAX, COPC,
  EPT, VPC and a directory; conditions and LASlib flags; depth limits;
- `info`, `summarise` with and without metrics, histogram widths and a
  filter, `delete_points` (algoname `filter`), `edit_attribute`,
  `add_extrabytes` (`add_attribute`), `remove_attribute(s)`,
  `keep_attributes`, `add_rgb`, `remove_rgb`, `set_crs` by code and by WKT,
  `stop_if` in both forms and in both modes, `nothing` in its three forms;
- `rasterize` without `connect`: metrics that stream and others, a window,
  `default_value`, merged, per-chunk, tags and `.vrt` outputs, circles,
  `dsm()`;
- `write_las` to LAS and LAZ, merged and per chunk, with and without
  `keep_buffer`, with `version` and `pdrf`, bounded COPC and EPT queries;
- the processing options (`processing_*`): the four strategies, `buffer`,
  `chunk`, `independent_files`, `noprocess`, `progress`, `verbose` and the
  three log files;
- empty chunks, overlapping files, tiles that share an edge.
