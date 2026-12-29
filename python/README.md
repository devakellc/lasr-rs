# lasrust

Processes airborne lidar point clouds: finds noise and the ground, makes terrain and
canopy models, finds trees and their crowns, thins, cuts and writes points. It reads
LAS, LAZ, COPC and EPT, from disk, over HTTP and from S3. The engine is written in Rust
and is inside the wheel; nothing else needs to be installed.

    pip install lasrust

```python
import lasrust

pipeline = (
    lasrust.classify_with_csf()
    + lasrust.dtm(1, "dtm.tif")
    + lasrust.local_maximum(5, ofile="trees.geojson")
)
pipeline.set_concurrent_points_strategy(8)
result = pipeline.execute("tiles/", memory="4G", progress=True)
```

The functions have the names, the arguments and the defaults of pylasr, the Python module of
lasR, so that most of its scripts run with `import lasrust as pylasr`. `callback`
gives the points of each chunk as arrays of NumPy, and cannot change them. Not here are
`write_pcd` and the functions that say how lasR itself was built or how much
memory there is. `help(lasrust.classify_with_csf)` says what a stage does.

A pipeline can also be JSON, as a dict or in a file:

```python
result = lasrust.run(
    {
        "pipeline": [
            {"algoname": "build_catalog", "files": ["tiles/"], "chunk": 500},
            {"algoname": "reader"},
            {"algoname": "summarise", "filter": ["Classification == 2"]},
        ]
    },
    threads=8,
    memory="4G",
    progress=True,
)
print(result["data"][0]["summary"]["npoints"])

lasrust.run("pipeline.json")  # the same from a file
lasrust.plan("pipeline.json")  # what a run would read, and how
lasrust.info("tiles/")  # what the headers say
```

The [guide for Python](https://github.com/devakellc/lasrust/blob/main/docs/python.md) goes on
from here. [Pipelines](https://github.com/devakellc/lasrust/blob/main/docs/pipelines.md)
lists the stages, and [Results](https://github.com/devakellc/lasrust/blob/main/docs/results.md)
says what comes back. `help(lasrust.run)` has the options, the events and the errors.

lasrust is a rewrite of [lasR](https://github.com/r-lidar/lasR), under the same license,
GPL-3.
