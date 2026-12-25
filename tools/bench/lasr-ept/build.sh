#!/bin/sh
# Builds the image of lasR's branch parallel-ept-acquisition, for QR-5 (see the
# Dockerfile beside it): 3 GB, on top of the image of tools/reference, which must be
# there.
#
#   sg docker -c 'tools/bench/lasr-ept/build.sh'
#
# LASR_EPT_IMAGE sets the tag (default lasr-rs-ept:67b1cb14); JOBS the parallel
# compile jobs (default 3).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
tag=${LASR_EPT_IMAGE:-lasr-rs-ept:67b1cb14}
docker build --platform linux/amd64 --progress=plain --build-arg JOBS="${JOBS:-3}" \
    -t "$tag" "$here"
echo "image: $tag"
