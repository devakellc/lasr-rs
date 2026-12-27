#!/usr/bin/env bash
# The measurement of record of the engine (plan P2a-4h, docs/benchmarks.md):
#
#   sg docker -c 'tools/bench/engine.sh OUT [TILES]'
#
# TILES holds the four benchmark tiles, $LASRUST_DATA/benchmark by default. It takes
# three and a quarter hours, by an estimate from trials, on the machine of docs/benchmarks.md,
# and needs that machine alone; docker with the image of tools/reference; 5 GB in
# /dev/shm, or the directory WORK_IN, where the tiles are copied, and 15 GB of memory.
# Nothing has to be watched.
#
# It writes, and OUT must not exist yet:
#
# - OUT/engine.log, the log of tools/bench/engine.py, in which each part is whole
#   once the script printed its last round: one tile (QR-1, QR-2) and the four tiles
#   come first, in the first 80 minutes or so;
# - OUT/replay.log, the replay of the remote query (QR-4), when $LASRUST_DATA/replay
#   is there;
# - OUT/tables.md, the tables for docs/benchmarks.md.
#
# Whether the machine was quiet: the script refuses to begin, and waits before each
# part, while others keep half a CPU busy. The tables say how many rounds count,
# and give no verdict on fewer than five; when most do not count, measure again.
# A script that was stopped leaves a log without its end: the tables of what is
# in it come with
#
#   python3 tools/bench/engine.py tables --cut OUT/engine.log
#
# PARTS, "tile tiles" for example, and ROUNDS, 7 by default, make it shorter: of
# seven, two may be disturbed and there is a verdict all the same. CPUS, a list for
# taskset, is for a trial on a machine that others use. For a second run of the night:
# OCTREE is the COPC file that the part `split` needs, which is not run without it:
#
#   sg docker -c 'python3 tools/bench/engine.py octree FILE.copc.laz --data TILES'
#
# UNCHECKED=1 leaves out the comparison of the points, NO_REPLAY=1 the replay.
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
trap 'trap "" INT; [ ! -f "$OUT/engine.log" ] || echo "what was measured until then: python3 tools/bench/engine.py tables --cut $OUT/engine.log" >&2; echo "stopped by hand; to begin again, give another OUT" >&2; exit 130' INT
TILES=${2:-${LASRUST_DATA:?set it, or give the directory of the tiles}/benchmark}
cd "$(dirname "$0")/../.."
# NOTHING=1, by tools/bench/machine.py: begin and end, build and measure nothing.
if [ -z "${NOTHING:-}" ] && [ -n "$(git status --porcelain)" ]; then
    echo "commit first: a measurement of record names its commit" >&2
    exit 2
fi
[ -n "${NOTHING:-}" ] || cargo build --release -p lasrust-engine --example run --example split -p lasrust-io --example readers
[ -n "${NOTHING:-}" ] || cargo test --release -p lasrust-engine --test runs --no-run
WORK=$(mktemp -d "${WORK_IN:-/dev/shm}"/lasrust-engine-XXXXXX)
trap 'rm -rf "$WORK"' EXIT
cp "$TILES"/USGS_LPC_CA_NorthCoastRanges_B23_{502378,502379,503378,503379}.laz "$WORK"

[ -z "${OCTREE:-}" ] || cp "$OCTREE" "$WORK/octree.copc.laz"
read -ra parts <<<"${PARTS:-tile tiles memory most ${OCTREE:+split} fine beyond small look}"
python3 tools/bench/engine.py run "$OUT/engine.log" ${NOTHING:+--nothing} --data "$WORK" --parts "${parts[@]}" \
    --rounds "${ROUNDS:-7}" ${CPUS:+--cpus "$CPUS"} ${LEAN:+--lean} ${CHECKED:+--checked "$CHECKED"} ${UNCHECKED:+--unchecked} \
    ${OCTREE:+--octree "$WORK/octree.copc.laz"}
python3 tools/bench/engine.py tables "$OUT/engine.log" >"$OUT/tables.md"
if [ -d "${LASRUST_DATA:-}/replay" ] && [ -z "${NO_REPLAY:-}" ]; then
    timeout -k 30 3300 taskset -c "${CPUS:-$(python3 tools/bench/machine.py cpus 8)}" cargo test --release -p lasrust-engine --test runs -- \
        --ignored --nocapture replay >"$OUT/replay.log" 2>&1 &
    # It has a group of its own, which Ctrl-C does not reach.
    replay=$!
    trap 'trap "" INT; kill "$replay" 2>/dev/null || true; wait "$replay" || true; echo "stopped by hand in the replay; the tables are in $OUT/tables.md" >&2; exit 130' INT
    wait "$replay"
fi
echo "done: $OUT/tables.md"
