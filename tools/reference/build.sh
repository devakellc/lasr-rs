#!/bin/sh
# Build the reference image of plan 2.4 (see README.md in this directory).
#
#   tools/reference/build.sh [extra docker build options]
#
# LASR_RS_REFERENCE_IMAGE sets the tag (default lasr-rs-reference:d106d8a4);
# JOBS the parallel compile jobs (default 8). The image is local: nothing is
# pushed. The build log goes to standard error, then the elapsed time and the
# size of the image are printed.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
tag=${LASR_RS_REFERENCE_IMAGE:-lasr-rs-reference:d106d8a4}
jobs=${JOBS:-8}

start=$(date +%s)
docker build --platform linux/amd64 --progress=plain --build-arg JOBS="$jobs" \
    -t "$tag" "$@" "$here"
end=$(date +%s)

size=$(docker image inspect --format '{{.Size}}' "$tag")
echo "image: $tag"
echo "build time: $((end - start)) s"
echo "size: $size bytes ($((size / 1000000)) MB)"
