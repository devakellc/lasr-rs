# Reference tooling

The tooling of plan 2.4 (work package P0-2): an image that holds lasR at the
reference commit with PDAL and GDAL, a corpus of lasR pipelines, a runner, and
a converter that turns lasR's outputs into golden files that tier 1 tests read
without any tool (spec VF-1, VF-2).

| File | Role |
|---|---|
| [Dockerfile](Dockerfile) | The image |
| [build.sh](build.sh) | Builds the image, prints its build time and size |
| [run.sh](run.sh) | Runs a step below inside the image |
| [lasr_run.py](lasr_run.py) | The driver: runs one JSON pipeline, writes the result JSON |
| [corpus.R](corpus.R), [corpus.py](corpus.py) | Write the JSON of the corpus with lasR's own functions |
| [run_corpus.py](run_corpus.py) | Runs the corpus through lasR, with a manifest |
| [golden.py](golden.py) | Converts the outputs of a run into `tests/golden` |
| [check_keys.py](check_keys.py) | Compares the keys of the corpus with the spec (decision D8) |
| [versions.py](versions.py) | Records the versions of the tools when the image is built |

The corpus is described in [tests/corpus/README.md](../../tests/corpus/README.md)
and the golden files in [tests/golden/README.md](../../tests/golden/README.md).

## The image

`lasr-rs-reference:d106d8a4`, built from `ubuntu:24.04` pinned by digest, with
every Ubuntu package taken from the archive snapshot `20261201T000000Z`. It
holds:

| Tool | Version | From |
|---|---|---|
| lasR, R package | 0.23.0, commit `d106d8a45ef7` | `github.com/r-lidar/lasR`, fetched by commit; installed in the private library `/opt/lasr/rlib` |
| pylasr, lasR's Python module | same commit (the module calls itself 0.17.4) | Built with lasR's own `python/CMakeLists.txt`, in `/opt/lasr/python` |
| R, Rcpp | 4.3.3, 1.0.12 | Ubuntu |
| GDAL, PROJ | 3.8.4, 9.4.0 | Ubuntu |
| PDAL | 2.9.0 | Release tarball, checked by SHA-256, built from source (Ubuntu 24.04 has no PDAL package) |
| LAStools `laszip`, `lasinfo` | commit `c46290ec393c` | `github.com/LAStools/LAStools`, fetched by commit |
| Python, numpy, GDAL bindings, pybind11, GCC | 3.12.3, Ubuntu's, 3.8.4, 2.11.1, 13.3.0 | Ubuntu |

These are the versions of the lasR build measured in
[docs/benchmarks.md](../../docs/benchmarks.md). `/opt/lasr/versions.json`
records them; every run copies it into its manifest. lasR's source stays in
the image, in `/opt/lasr/src`.

The image is 1,453,738,536 bytes (1.45 GB). A build without cache took 310 s
(5 min 10 s) on the development machine (30 logical CPUs, 8 compile jobs, the
base image already pulled): 104 s for the Ubuntu packages, 89 s for PDAL,
36 s for the R package, 49 s for pylasr, 17 s for LAStools.

### The driver

`lasr-run pipeline.json -o result.json` runs a pipeline with pylasr's
`execute()`, which returns `Engine::to_json`, and writes that result as lasR
returned it. R's `exec()` returns R objects instead (VF-2). pylasr was chosen
over lasR's standalone executable because it builds with lasR's own files
unchanged, while the executable does not build at the reference commit: the
`Makefile` does not compile `src/LASRapi`, compiles `RcppExports.cpp`, which
needs Rcpp, and `src/main.cpp` declares a global
`execute(file, async_file)` that exists nowhere (the function is
`api::execute(file)`). The executable would also print the result on
standard output, mixed with what stages such as `info` print there.

The R package is still needed: its functions build the pipelines.

## Commands

From the root of the repository, with the data directory of
[tests/data/README.md](../../tests/data/README.md) filled
(`python3 tools/data/fetch.py --group lasr`). `LASR_RS_DATA` points to it
(default `data/`); the runs go to `LASR_RS_RUNS` (default
`$LASR_RS_DATA/reference/runs`).

```sh
tools/reference/build.sh                 # build the image (5 minutes)
tools/reference/run.sh corpus            # tests/corpus/*.json from the .R
tools/reference/run.sh corpus --check    # fail if a JSON would change
tools/reference/run.sh run               # run every case through lasR
tools/reference/run.sh run summarise_bcts reader_flags   # some cases
tools/reference/run.sh golden            # tests/golden from the last run
tools/reference/run.sh golden --check    # fail if a golden file would change
python3 tools/reference/check_keys.py    # decision D8, needs no image
tools/reference/run.sh shell             # a shell in the image
```

`build.sh` takes `JOBS` (parallel compile jobs, default 8) and
`LASR_RS_REFERENCE_IMAGE` (the tag); `run.sh` takes the same tag. Nothing is
pushed to a registry. Each step runs in a container that is removed when it
exits, as the calling user, with the repository at `/work` (read-only for
`run`), the data directory read-only at `/data` and the runs at `/runs`.

To add a case: write `tests/corpus/<id>.R`, then run `corpus`, `run <id>` and
`golden`, and commit the three results. A full run of the 78 cases takes
about 25 seconds.

## What a run leaves

`$LASR_RS_RUNS/manifest.json` records the lasR commit, the image tag and
identifier, the versions of the tools, the SHA-256 and size of every input
(with its placeholder), and per case: the exit status and its outcome (`ok`,
`error` or `crash`), the outcome the case expects, the time, lasR's error
message, the files written and the files lasR wrote beside its inputs.
`$LASR_RS_RUNS/<id>/` holds the pipeline as run, `result.json`, `error.txt`,
`log.txt` (standard output and error) and `out/`.

lasR writes `.lax` files beside its inputs when a buffer or several queries
need an index that is missing (spec V4). So that it never writes into
`tests/data` or the data directory, each case reads its inputs through a tree
of symbolic links of its own, `<id>/in/`; what lasR adds there is listed in
the manifest as `written_beside_inputs`.

A run fails when a case does not give the outcome its header expects
(`Expect:`, default `ok`): one case documents a crash of lasR, another an
error.
