#!/usr/bin/env bash
# The terrain stages of `lasrust run` beside those of lasR (plan, exit of phase 3,
# docs/benchmarks.md):
#
#   sg docker -c 'tools/bench/terrain_time.sh OUT [TILES]'
#
# TILES holds the benchmark tiles, $LASRUST_DATA/benchmark by default, of which it uses
# the first, and of all four for the part `tiles`. It needs the machine alone, 6 GB in
# /dev/shm, or the directory WORK_IN, 15 GB of memory, and docker with the image of
# tools/reference.
#
# It writes OUT/terrain.log, the log of tools/bench/terrain_time.py, and OUT/tables.md. OUT
# must not exist yet. The parts, what they do, and the rule for a disturbed round are in
# tools/bench/terrain_time.py; PARTS="dtm surfaces", ROUNDS and CPUS are as for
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
trap 'trap "" INT; [ ! -f "$OUT/terrain.log" ] || echo "what was measured until then: python3 tools/bench/terrain_time.py tables --cut $OUT/terrain.log" >&2; echo "stopped by hand; to begin again, give another OUT" >&2; exit 130' INT
TILES=${2:-${LASRUST_DATA:?set it, or give the directory of the tiles}/benchmark}
TILES=$(cd "$TILES" && pwd)
cd "$(dirname "$0")/../.."
# NOTHING=1, by tools/bench/machine.py: begin and end, build and measure nothing.
if [ -z "${NOTHING:-}" ] && [ -n "$(git status --porcelain)" ]; then
    echo "commit first: a measurement of record names its commit" >&2
    exit 2
fi
read -ra parts <<<"${PARTS:-dtm trees surfaces ground noise tiles}"
timeout 60 docker image inspect "${LASR_IMAGE:-lasr-rs-reference:c16f7aa9}" >/dev/null
[ -n "${NOTHING:-}" ] || cargo build --release -p lasrust-cli
WORK=$(mktemp -d "${WORK_IN:-/dev/shm}"/lasrust-terrain-XXXXXX)
trap 'rm -rf "$WORK"' EXIT
tiles=(502378)
[[ " ${parts[*]} " != *" tiles "* ]] || tiles=(502378 502379 503378 503379)
for tile in "${tiles[@]}"; do cp "$TILES/USGS_LPC_CA_NorthCoastRanges_B23_$tile.laz" "$WORK"; done

python3 tools/bench/terrain_time.py run "$OUT/terrain.log" ${NOTHING:+--nothing} --data "$WORK" --parts "${parts[@]}" \
    --rounds "${ROUNDS:-7}" ${CPUS:+--cpus "$CPUS"}
python3 tools/bench/terrain_time.py tables "$OUT/terrain.log" >"$OUT/tables.md"
echo "done: $OUT/tables.md"
