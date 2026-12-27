#!/usr/bin/env bash
# The numbers of the exit of phase 3 beside lasR (docs/plan.md, section 8), but for
# the time:
#
#   sg docker -c 'tools/bench/terrain.sh OUT'
#
# On Topography.las, MixedConifer.las and 200 by 200 m of the first benchmark tile,
# all in $LASRUST_DATA. lasR runs on one thread, in the image of tools/reference, 20
# times where the exit asks for the range of its runs, and never on a whole tile: the
# square is cut by lasrust. It takes some minutes and needs no quiet machine, 2 CPUs and
# 1 GB in a new directory beneath TMPDIR, which it removes.
#
# OUT, which must not exist yet, gets the table and names the commit and the image. The
# script fails when a line of the exit does not hold. LASRUST is the program to measure,
# built by this script when it is not set.
set -euo pipefail

if [ $# -ne 1 ]; then
    sed -n '2,/^set -/{/^#/p}' "$0" >&2
    exit 2
fi
if [ -e "$1" ]; then
    echo "$1 exists" >&2
    exit 2
fi
out=$(realpath "$1")
cd "$(dirname "$0")/../.."
data=${LASRUST_DATA:?set it to the data directory}
image=${LASRUST_REFERENCE_IMAGE:-lasr-rs-reference:c16f7aa9}
if [ -z "${LASRUST:-}" ]; then
    cargo build --release -p lasrust-cli
    LASRUST=${CARGO_TARGET_DIR:-target}/release/lasrust
fi
work=$(mktemp -d "${TMPDIR:-/tmp}/lasrust-terrain-XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/clouds"
cp "$data"/lasr/{Topography,MixedConifer}.las "$work/clouds"

# The same paths in the container and out of it.
in_image() {
    timeout "$1" docker run --rm --platform linux/amd64 --cpus 2 --user "$(id -u):$(id -g)" \
        --name "lasrust-terrain-$$" -e HOME=/tmp -v "$PWD/tools/bench:/bench:ro" \
        -v "$work:$work" "$image" python3 /bench/terrain.py "${@:2}"
}
python3 tools/bench/terrain.py cut "$work" \
    "$data/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz" "$LASRUST"
in_image 600 distinct "$work"
in_image 3600 lasr "$work" lasr-run
python3 tools/bench/terrain.py lasrust "$work" "$LASRUST"
{
    echo "commit $(git rev-parse HEAD)$([ -z "$(git status --porcelain)" ] || echo ', changed')"
    echo "image $(docker image inspect --format '{{.Id}}' "$image")"
    in_image 600 table "$work"
} >"$out" && met=0 || met=$?
cat "$out"
exit "$met"
