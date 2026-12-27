#!/usr/bin/env bash
# A COPC file of a benchmark tile, by `lasrust run` and by lasR (D370, docs/benchmarks.md):
#
#   sg docker -c 'tools/bench/copc.sh OUT [TILES]'
#
# TILES holds the benchmark tiles, $LASRUST_DATA/benchmark by default, of which it uses
# the first. It needs the machine alone, 3 GB in /dev/shm, or the directory WORK_IN, for
# what is read, 4 GB on the local disk of OUT for what is written, 15 GB of memory, and
# docker with the images of tools/reference and of tools/bench/lasr-copc.
#
# It writes OUT/copc.log, the log of tools/bench/copc.py, and OUT/tables.md. OUT must not
# exist yet. The parts, what they do, and the rule for a disturbed round are in
# tools/bench/copc.py; PARTS="tile orders", ROUNDS and CPUS are as for
# tools/bench/engine.sh.
set -euo pipefail

if [ $# -lt 1 ]; then
    sed -n '2,/^set -/{/^#/p}' "$0" >&2
    exit 2
fi
# shellcheck source=tools/bench/ready.sh
. "$(dirname "$0")/ready.sh"
ready "$1"
judged
mkdir "$1"
OUT=$(cd "$1" && pwd)
# After Ctrl-C nothing stays: what python3 started it ends itself, and the rest goes here.
trap 'trap "" INT; [ ! -f "$OUT/copc.log" ] || echo "what was measured until then: python3 tools/bench/copc.py tables --cut $OUT/copc.log" >&2; echo "stopped by hand; to begin again, give another OUT" >&2; exit 130' INT
TILES=${2:-${LASRUST_DATA:?set it, or give the directory of the tiles}/benchmark}
TILES=$(cd "$TILES" && pwd)
cd "$(dirname "$0")/../.."
# NOTHING=1, by tools/bench/machine.py: begin and end, build and measure nothing.
if [ -z "${NOTHING:-}" ] && [ -n "$(git status --porcelain)" ]; then
    echo "commit first: a measurement of record names its commit" >&2
    exit 2
fi
read -ra parts <<<"${PARTS:-tile orders}"
for image in "${LASR_IMAGE:-lasr-rs-reference:c16f7aa9}" "${LASR_COPC_IMAGE:-lasr-rs-copc:4c33c16a}"; do
    timeout 60 docker image inspect "$image" >/dev/null
done
[ -n "${NOTHING:-}" ] || cargo build --release -p lasrust-cli
WORK=$(mktemp -d "${WORK_IN:-/dev/shm}"/lasrust-copc-XXXXXX)
trap 'rm -rf "$WORK"' EXIT
cp "$TILES/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz" "$WORK"

python3 tools/bench/copc.py run "$OUT/copc.log" ${NOTHING:+--nothing} --data "$WORK" --parts "${parts[@]}" \
    --rounds "${ROUNDS:-7}" ${CPUS:+--cpus "$CPUS"}
python3 tools/bench/copc.py tables "$OUT/copc.log" >"$OUT/tables.md"
echo "done: $OUT/tables.md"
