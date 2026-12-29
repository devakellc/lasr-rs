#!/bin/sh
# Run a step of the reference tooling inside the reference image (plan 2.4).
#
#   tools/reference/run.sh corpus [--check]   regenerate tests/corpus/*.json
#   tools/reference/run.sh run [case ...]     run the corpus through lasR
#   tools/reference/run.sh cells [--check]    list the cells lasrust changes
#   tools/reference/run.sh golden [--check]   regenerate tests/golden from a run
#   tools/reference/run.sh grid [--check]     tests/golden/grid from lasR's Grid
#   tools/reference/run.sh crowns [--check]   tests/golden/crowns: the crowns of
#                                             trees that lasR grows
#   tools/reference/run.sh csf [--check]      tests/golden/csf: lasR's cloth
#                                             simulation on one thread
#   tools/reference/run.sh delaunay [--check] tests/golden/delaunay from lasR's
#                                             delaunator
#   tools/reference/run.sh filters [--check]  tests/golden/raster_filters: what
#                                             lasR's focal and pit_fill make
#   tools/reference/run.sh index [--check]    tests/golden/index: neighbours and
#                                             points of shapes, from lasR's
#                                             indexes
#   tools/reference/run.sh noise [--check]    tests/golden/noise: the points that
#                                             lasR classifies as noise
#   tools/reference/run.sh transform_with [--check]
#                                             tests/golden/transform_with:
#                                             rasters with holes and what lasR's
#                                             transform_with stores with them
#   tools/reference/run.sh shape [--check]    tests/golden/shape: what lasR's
#                                             svd gives points
#   tools/reference/run.sh tops [--check]     tests/golden/tops: the tops that
#                                             lasR finds
#   tools/reference/run.sh inputs [--check]   tests/golden/inputs: the fixtures
#                                             as PDAL reads them
#   tools/reference/run.sh lax [--check]      tests/golden/lax: what LASlib
#                                             selects with .lax files
#   tools/reference/run.sh laz [--check]      tests/golden/laz: LAZ files that
#                                             laszip and PDAL make, and what
#                                             laszip decompresses from them
#   tools/reference/run.sh copc [--check]     tests/golden/copc: COPC files and
#                                             what lasR and PDAL read from
#                                             them under queries
#   tools/reference/run.sh info [--check]     compare tests/golden/info, what
#                                             lasrust info prints, with pdal info
#   tools/reference/run.sh written [--check]  tests/golden/written: what lasR,
#                                             PDAL and LAStools read from the
#                                             files that lasrust wrote
#   tools/reference/run.sh voxels [--check]   tests/golden/voxels: what lasR's
#                                             stages on voxels and cells keep
#   tools/reference/run.sh cog [--check]      tests/golden/cog: what GDAL finds
#                                             in the Cloud Optimized GeoTIFF
#                                             files that a test wrote into
#                                             target/cog
#   tools/reference/run.sh geotiff [--check]  tests/golden/geotiff: what GDAL
#                                             reads from the rasters that
#                                             lasrust wrote
#   tools/reference/run.sh geotiff_read [--check]
#                                             tests/golden/geotiff_read: GeoTIFF
#                                             files of GDAL and what it reads
#                                             from them
#   tools/reference/run.sh geojson [--check]  tests/golden/geojson: what GDAL
#                                             reads from the vectors that
#                                             lasrust wrote
#   tools/reference/run.sh flatgeobuf [--check]  tests/golden/flatgeobuf: the
#                                             same of the FlatGeobuf files
#   tools/reference/run.sh geopackage [--check]  tests/golden/geopackage: the
#                                             same of the GeoPackage files, and
#                                             what SQLite finds wrong with them
#   tools/reference/run.sh outline [--check]  tests/golden/outline: what GDAL
#                                             finds of outlines of triangles
#                                             that lasrust made
#   tools/reference/run.sh fixtures [--check] tests/data/synthetic: the
#                                             synthetic fixtures, with PDAL
#                                             and LAStools
#   tools/reference/run.sh indexes [--check]  tests/data/indexes: small clouds
#                                             with the spatial indexes of lasR
#   tools/reference/run.sh shell              a shell in the image
#
# Mounts: the repository read-only at /work, except the directory the step
# writes (tests/corpus for corpus, tests/corpus/cells for cells, tests/golden
# for golden, tests/golden/crowns for crowns, tests/golden/csf for csf,
# tests/golden/grid for grid, tests/golden/delaunay for delaunay,
# tests/golden/raster_filters for filters, tests/golden/index for index,
# tests/golden/noise for noise, tests/golden/shape for shape,
# tests/golden/transform_with for transform_with,
# tests/golden/tops for tops, tests/golden/inputs for inputs,
# tests/golden/lax for lax, tests/golden/laz for laz, tests/golden/copc for copc,
# tests/golden/info for info,
# tests/golden/written for written, tests/golden/voxels for voxels,
# tests/golden/cog for cog, tests/golden/geotiff for geotiff,
# tests/golden/geotiff_read for geotiff_read,
# tests/golden/geojson for geojson, tests/golden/flatgeobuf for flatgeobuf,
# tests/golden/geopackage for geopackage,
# tests/golden/outline for outline,
# tests/data for fixtures, which replaces tests/data/synthetic, and for indexes);
# the data
# directory (LASRUST_DATA, default data/ in the repository) read-only at /data;
# the directory of runs (LASRUST_RUNS, default <data directory>/reference/runs)
# at /runs. The
# container runs as the calling user, so that the files it writes are theirs,
# and is removed when it exits.
# LASRUST_CPUS, when set, is passed to --cpuset-cpus (for example 0 to pin
# the run to one CPU).
set -eu

repo=$(cd "$(dirname "$0")/../.." && pwd)
image=${LASRUST_REFERENCE_IMAGE:-lasr-rs-reference:c16f7aa9}
data=${LASRUST_DATA:-$repo/data}
runs=${LASRUST_RUNS:-$data/reference/runs}

if [ $# -lt 1 ]; then
    sed -n '2,/^# Mounts/{/^# Mounts/!p}' "$0" >&2
    exit 2
fi
step=$1
shift

writable=
case $step in
    corpus) cmd="python3 tools/reference/corpus.py"; writable=tests/corpus ;;
    run) cmd="python3 tools/reference/run_corpus.py" ;;
    cells) cmd="python3 tools/reference/deviation_cells.py"; writable=tests/corpus/cells ;;
    golden) cmd="python3 tools/reference/golden.py"; writable=tests/golden ;;
    grid) cmd="python3 tools/reference/grid_cases.py"; writable=tests/golden/grid ;;
    crowns) cmd="python3 tools/reference/crown_cases.py"; writable=tests/golden/crowns ;;
    csf) cmd="python3 tools/reference/csf_cases.py"; writable=tests/golden/csf ;;
    delaunay) cmd="python3 tools/reference/delaunay_cases.py"; writable=tests/golden/delaunay ;;
    filters) cmd="python3 tools/reference/raster_filter_cases.py"; writable=tests/golden/raster_filters ;;
    index) cmd="python3 tools/reference/index_cases.py"; writable=tests/golden/index ;;
    noise) cmd="python3 tools/reference/noise.py"; writable=tests/golden/noise ;;
    transform_with) cmd="python3 tools/reference/transform_with.py"; writable=tests/golden/transform_with ;;
    shape) cmd="python3 tools/reference/shape.py"; writable=tests/golden/shape ;;
    tops) cmd="python3 tools/reference/tops.py"; writable=tests/golden/tops ;;
    inputs) cmd="python3 tools/reference/inputs.py"; writable=tests/golden/inputs ;;
    lax) cmd="python3 tools/reference/lax.py"; writable=tests/golden/lax ;;
    laz) cmd="python3 tools/reference/laz.py"; writable=tests/golden/laz ;;
    copc) cmd="python3 tools/reference/copc.py"; writable=tests/golden/copc ;;
    info) cmd="python3 tools/reference/info.py"; writable=tests/golden/info ;;
    written) cmd="python3 tools/reference/written.py"; writable=tests/golden/written ;;
    voxels) cmd="python3 tools/reference/voxels.py"; writable=tests/golden/voxels ;;
    cog) cmd="python3 tools/reference/cog.py"; writable=tests/golden/cog ;;
    geotiff) cmd="python3 tools/reference/geotiff.py"; writable=tests/golden/geotiff ;;
    geotiff_read) cmd="python3 tools/reference/geotiff_read.py"; writable=tests/golden/geotiff_read ;;
    geojson) cmd="python3 tools/reference/geojson.py"; writable=tests/golden/geojson ;;
    flatgeobuf) cmd="python3 tools/reference/flatgeobuf.py"; writable=tests/golden/flatgeobuf ;;
    geopackage) cmd="python3 tools/reference/geopackage.py"; writable=tests/golden/geopackage ;;
    outline) cmd="python3 tools/reference/outline.py"; writable=tests/golden/outline ;;
    fixtures) cmd="python3 tools/fixtures/generate.py"; writable=tests/data ;;
    heights) cmd="python3 tools/fixtures/heights.py"; writable=tests/data ;;
    terrain) cmd="python3 tools/fixtures/terrain.py"; writable=tests/data ;;
    indexes) cmd="python3 tools/fixtures/indexes.py"; writable=tests/data ;;
    shell) cmd="bash" ;;
    *) echo "unknown step: $step" >&2; exit 2 ;;
esac

mkdir -p "$runs"
image_id=$(docker image inspect --format '{{.Id}}' "$image")

# The arguments of the step are case identifiers and options: no spaces.
args="$*"
set -- -v "$repo:/work:ro"
if [ -n "$writable" ]; then
    set -- "$@" -v "$repo/$writable:/work/$writable"
fi
if [ -n "${LASRUST_CPUS:-}" ]; then
    set -- "$@" --cpuset-cpus "$LASRUST_CPUS"
fi
if [ -t 0 ] && [ -t 1 ]; then
    set -- "$@" -it
fi

# shellcheck disable=SC2086 # $cmd and $args are split on purpose
exec docker run --rm --platform linux/amd64 "$@" \
    --name "lasrust-reference-$step-$$" \
    --user "$(id -u):$(id -g)" \
    -e HOME=/tmp \
    -e LASRUST_REFERENCE_IMAGE="$image" \
    -e LASRUST_REFERENCE_IMAGE_ID="$image_id" \
    -v "$data:/data:ro" \
    -v "$runs:/runs" \
    -w /work \
    "$image" $cmd $args
