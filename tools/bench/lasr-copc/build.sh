#!/bin/sh
# Builds the image of lasR's branch copc-stack, whose experimental COPC writer D370 is
# held against: the recipe of tools/bench/lasr-ept with another commit, on top of the
# image of tools/reference, which must be there. The branch is deleted; the commit is the
# head of pull request 341 of r-lidar/lasR.
#
#   sg docker -c 'tools/bench/lasr-copc/build.sh'
#
# LASR_COPC_IMAGE sets the tag (default lasr-rs-copc:4c33c16a); JOBS the parallel
# compile jobs (default 3).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
tag=${LASR_COPC_IMAGE:-lasr-rs-copc:4c33c16a}
docker build --platform linux/amd64 --progress=plain --build-arg JOBS="${JOBS:-3}" \
    --build-arg LASR_COMMIT=4c33c16afa71d9938ccdb957cc7820079fabbe1d -t "$tag" "$here/../lasr-ept"
echo "image: $tag"
