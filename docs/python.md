# lasrust from Python

The Python package has the whole engine in it: nothing else needs to be installed. It
needs Python 3.10 or later, on Linux (x86-64 and arm64, glibc 2.28 or later, such as RHEL 8,
Debian 10 and Ubuntu 20.04), macOS 11 or later on arm64, or 64-bit Windows.

- [Installing](#installing)
- [A first pipeline](#a-first-pipeline)
- [What comes back](#what-comes-back)
- [Threads, memory and chunks](#threads-memory-and-chunks)
- [Looking before a run](#looking-before-a-run)
- [Progress, warnings and errors](#progress-warnings-and-errors)
- [Stopping and going on](#stopping-and-going-on)
- [Pipelines as JSON](#pipelines-as-json)
- [From pylasr](#from-pylasr)

<!-- python/tests/test_documents.py runs the blocks of Python, in order and in one
session, in a directory with the two tiles of tests/data/synthetic/edges/tiles as
`tiles/`. -->

## Installing

From version 0.3.0 on:

```sh
pip install lasrust
```

A clone of the repository, with [rustup](https://rustup.rs) and a C compiler, gives the
package of its sources with `pip install ./python`.

## A first pipeline

A pipeline is a sum of stages. Each stage is a function, and
[Pipelines](pipelines.md) says what each does and needs; `help(lasrust.rasterize)` has it in
short.

```python
import lasrust

pipeline = lasrust.summarise() + lasrust.rasterize(10, 10, "z_max", ofile="highest.tif")
result = pipeline.execute("tiles/")
```

The sources are files, directories, virtual point clouds (`.vpc`) and EPT datasets, one or a
list of them, on disk, over HTTP or on S3. The points of neighbouring files are read as a
buffer where a stage needs them, so there are no seams between tiles.

## What comes back

`execute` gives a dict. Its `data` has an entry for each stage that returns something, by the
name of the stage: the files that it wrote, or what it counted. [Results](results.md) lists
them.

```python
print(result["data"][0]["summary"]["npoints"])
print(result["data"][1]["rasterize"])  # ['highest.tif']
```

`report` has the times, the memory and the warnings of the run. The points themselves do not
come to Python in this version: write them with `write_las`, and read that file.

## Threads, memory and chunks

A run has one thread unless it is told otherwise. Here it has all, and plans with 4 GB:

```python
pipeline.set_concurrent_points_strategy(0)
result = pipeline.execute("tiles/", memory="4G")
```

Files are read whole, one chunk each. `set_chunk` cuts them all into squares instead, in the
unit of their CRS, which large files need:

```python
pipeline.set_chunk(50)
result = pipeline.execute("tiles/")
```

## The points in Python

`callback` calls a function with the points of each chunk, as a dict that has an array of
NumPy for each attribute. What the function returns is in the result, a list with a value for
each chunk:

```python
def highest(points):
    return points["Z"].max() if len(points["Z"]) else None


found = lasrust.callback(highest, expose="xyz", drop_buffer=True).execute("tiles/")
print(found["data"][0]["callback"])
```

- `expose` names the attributes by letters, such as `"xyzit"` for the coordinates, the
  intensity and the GPS time; `help(lasrust.callback)` has them all. `"*"` gives every
  attribute, and a list such as `["Z", "Classification"]` those of these names. One that the
  points do not have is not in the dict.
- The arrays are of `float64`, whatever the attribute, as in pylasr. They are copies, and can
  be kept. Those of a large chunk take memory: `set_chunk`
  makes chunks smaller.
- The stages before it have done their work on the points, so that
  `lasrust.classify_with_csf() + lasrust.callback(...)` sees the ground.
- The function is called for one chunk at a time, in any order, and for a chunk without
  points too. While it works the other threads go on with other chunks.
- Without `drop_buffer` it also gets the points around the chunk, which other chunks have.
- When it returns `None` for all chunks, the result has no element for it.
- NumPy has to be there: `pip install numpy`.

## Looking before a run

`info` reads headers, and `plan` says what a run would read and in which chunks. Neither
reads points:

```python
headers = lasrust.info("tiles/")
planned = pipeline.plan("tiles/")
```

## Progress, warnings and errors

`progress=True` shows a line of progress. For a notebook or a program of your own, `on_event`
gets each event as a dict:

```python
def show(event):
    if event["kind"] == "progress":
        print(f"{event['percent']:.0f} %")
    elif event["kind"] == "warning":
        print("warning:", event["text"])


result = pipeline.execute("tiles/", on_event=show)
```

Without `on_event` a warning is one of Python's, of the class `lasrust.LasrustWarning`.

What goes wrong is a `lasrust.LasrustError`, which is a `ValueError`. It is a `PipelineError`
when the pipeline cannot be, and a `RunError` when the run did not go through:

```python
try:
    lasrust.summarise().execute("missing.las")
except lasrust.RunError as error:
    print(error.kind, error)
```

## Stopping and going on

Ctrl-C stops a run and removes the files that it had begun. A long run that writes files for
each chunk can note which are done, and go on from there after a stop:

```python
clipped = lasrust.write_las("clipped/*.laz", filter="Classification != 7")
clipped.set_chunk(50)
clipped.set_checkpoint("clipped.checkpoint")
clipped.execute("tiles/")
```

After a stop, the same pipeline goes on with `resume`:

```python
clipped.set_checkpoint("clipped.checkpoint", resume=True)
clipped.execute("tiles/")
```

## Trees by their numbers

In a GeoPackage file the number of a tree is the `fid` of its feature, so that a table of trees
has the numbers of the crowns of `region_growing`:

```python
import geopandas

lasrust.local_maximum(5, min_height=3, ofile="tops.gpkg").execute("tiles/")
trees = geopandas.read_file("tops.gpkg", fid_as_index=True)
```

The file has no spatial index. A `.fgb` file has one, and the numbers in its column `id`.

## Pipelines as JSON

`run` and `plan` take the JSON that the program `lasrust` runs, as the name of a file or as a
dict. A pipeline writes it too:

```python
pipeline.set_files("tiles/")
pipeline.write_json("pipeline.json")
result = lasrust.run("pipeline.json", threads=2)
```

## From pylasr

The functions have the names, the arguments and the defaults of pylasr, the Python module of
lasR, so most of its scripts run with one line changed:

```python
import lasrust as pylasr
```

What is not the same:

- The function of a `callback` can look at the points, and not change them: a dict that it
  returns is an error, or with `no_las_update=True` a value like any other. What it returns is
  in the result, which pylasr leaves out.
- `write_pcd` is not here, nor are `las_filter_usage`, `las_transform_usage`,
  `get_available_ram` and `get_total_ram`.
- Errors have other texts.
- [Differences from lasR](pipelines.md#differences-from-lasr) has those of the results.
