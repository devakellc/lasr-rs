#!/usr/bin/env bash
# Every measurement of record that is still to be made, one after the other
# (docs/benchmarks.md, "The night of the measurements").
# STILL OWED: the piece `exits` was never run from end to end, on no tiles. Before the
# first run of record, on the same evening and with the owner's word, comes a trial of it
# on cut tiles, with TRIAL=1 ROUNDS=1 PASSES=1 OFFLINE=1, whose tables.md are looked at.
#
#   sg docker -c 'tools/bench/night.sh OUT [TILES]'
#
# First it looks at what the measurements need, by tools/bench/machine.py, which can be
# run alone and changes nothing, and builds, so that what is missing is said in the first
# minutes. OUT/machine.txt names the machine, and so does each table: figures of two
# machines do not mix. Then come the PIECES, each into a directory of OUT with its
# name. Each stands for itself and takes two hours at most, or without PIECES the first
# alone, which has all that the exits of the phases 2a to 4 ask for:
#
# - exits: the raster of the four tiles on 1 and 16 threads (QR-3, QR-6), the memory
#   (QR-7), the remote query (QR-5), the DTM (phase 3), the tree tops (phase 4) and one tile
#   through the engine (QR-1, QR-2). It needs CHECKED, the log of an earlier comparison of
#   the points by the same commit, which can be made at any hour, whatever others do:
#
#     sg docker -c 'CPUS=$(python3 tools/bench/machine.py cpus 8) ROUNDS=0 NO_REPLAY=1 PARTS="tile tiles" tools/bench/engine.sh CHECK'
#     sg docker -c 'CHECKED=CHECK/engine.log tools/bench/night.sh OUT'
#
# No exit asks for the others, which can run on any other day:
#
# - readers: tools/bench/readers.sh, the readers alone, for QR-1 and QR-2 (P1-11), which
#   were measured in phase 1 on another machine;
# - tiles: tools/bench/engine.sh, the four tiles through the engine;
# - raster: tools/bench/whole.sh, the raster on 8 threads, and with points on 1 and 16;
# - surfaces: tools/bench/terrain_time.sh, canopy models, the classes of ground and noise;
# - terrain: tools/bench/terrain_time.sh, the DTM and the heights of the four tiles in chunks;
# - copc: tools/bench/copc.sh, a COPC file of one tile on 1, 8 and 16 threads (D370), and
# - copc-orders: the same of the tile with its points shuffled and sorted by GPS time, on 1
#   and 8. Both need the image of tools/bench/lasr-copc;
# - numbers: the parts `most` and `split` of tools/bench/engine.sh, three rounds: the numbers
#   of D214 and OQ-7. It needs OCTREE, the four tiles as one COPC file, made beforehand at
#   any hour, in some ten minutes, with 25 GB of memory:
#
#     sg docker -c 'python3 tools/bench/engine.py octree FILE.copc.laz --data TILES'
#
# - rest: the other parts of tools/bench/engine.sh, for its numbers;
# - second: tools/bench/whole.sh, a remote query to another host (OQ-6);
# - hosts: tools/bench/hosts.py, which needs no quiet machine.
#
# One that fails, as when others use the machine, does not keep the others from running,
# and a process that hangs is ended within the hour; the last lines say how each ended.
# OUT must not exist yet. For a trial, ROUNDS, PASSES and CPUS go to the scripts as they
# are, HOST_ARGS to hosts.py, and OFFLINE=1 leaves the public datasets out. It begins with
# TRIAL=1 alone, since no verdict is judged then.
set -euo pipefail
unset NOTHING JUDGED_BY

if [ $# -lt 1 ]; then
    sed -n '2,/^set -/{/^#/p}' "$0" >&2
    exit 2
fi
# shellcheck source=tools/bench/ready.sh
. "$(dirname "$0")/ready.sh"
ready "$1"
judged all
# The scripts of the pieces do not ask again: some have fewer rounds by themselves.
export JUDGED_BY=night
mkdir "$1"
OUT=$(cd "$1" && pwd)
TILES=${2:-${LASRUST_DATA:?set it, or give the directory of the tiles}/benchmark}
TILES=$(cd "$TILES" && pwd)
[ -z "${CHECKED:-}" ] || CHECKED=$(realpath "$CHECKED")
[ -z "${OCTREE:-}" ] || OCTREE=$(realpath "$OCTREE")
cd "$(dirname "$0")/../.."
read -ra pieces <<<"${PIECES:-exits}"

missing() {
    echo "not begun: $1" >&2
    rmdir "$OUT"
    exit 2
}
for one in "${pieces[@]}"; do
    [[ " exits readers tiles raster surfaces terrain copc copc-orders numbers rest second hosts " == *" $one "* ]] || missing "no piece $one"
done
[ -z "$(git status --porcelain)" ] || missing "commit first, a measurement of record names its commit"
if [[ " ${pieces[*]} " =~ " "(exits|tiles)" " ]]; then
    [ -n "${CHECKED:-}" ] || missing "no CHECKED, the log of a comparison of the points by this commit"
    python3 tools/bench/engine.py checked "$CHECKED" --data "$TILES" || missing "the points were not compared for this"
fi
if [[ " ${pieces[*]} " == *" numbers "* ]]; then
    [ -f "${OCTREE:-}" ] || missing "no OCTREE, the four tiles as one COPC file"
fi
# What the machine lacks, all of it at once. A trial, on CPUs that are given, may run beside others.
python3 tools/bench/machine.py check "${pieces[@]}" --data "$TILES" --out "$OUT" \
    ${OCTREE:+--octree "$OCTREE"} ${OFFLINE:+--offline} ${CPUS:+--busy} || missing "the lines above say what is missing"
[ -d "${LASRUST_DATA:-}/replay" ] || echo "without the replay (QR-4): no \$LASRUST_DATA/replay" >&2

# After Ctrl-C the piece that ran has ended, and no other begins.
left=("${pieces[@]}")
stopped() {
    trap "" INT
    # What the readers said is in their log alone.
    { grep -h "may be left" "$OUT/readers/readers.log" 2>/dev/null || true; } >&2
    echo "stopped by hand; what was measured is in $OUT; to go on, with another OUT:" \
        "${TRIAL:+TRIAL=1 }${CPUS:+CPUS=$CPUS }${ROUNDS:+ROUNDS=$ROUNDS }${PASSES:+PASSES=$PASSES }${OFFLINE:+OFFLINE=$OFFLINE }${CHECKED:+CHECKED=$CHECKED }${OCTREE:+OCTREE=$OCTREE }PIECES=\"${left[*]}\" tools/bench/night.sh OUT $TILES" |
        tee -i -a "$OUT/stopped.txt" >&2
    exit 130
}
trap stopped INT

# Nothing is begun before this line, and nothing is measured before the builds are done.
cargo build --release -p lasrust-cli -p lasrust-engine -p lasrust-io --examples --bins
cargo test --release -p lasrust-engine --test runs --no-run
cargo test --release -p lasrust-io --lib --no-run

status=0
ends=()
work=
# Also after a stop by hand nothing stays in memory.
trap '[ -z "$work" ] || rm -rf "$work"' EXIT
python3 tools/bench/machine.py show | tee "$OUT/machine.txt"

# measure NAME SCRIPT PARTS: a script into its own directory. One that fails keeps no
# other from running.
measure() {
    local name=$1 script=$2 parts=$3 gone
    if PARTS=$parts "tools/bench/$script.sh" "$OUT/$name" "$TILES" 2>&1 | tee -i "$OUT/$name.out"; then
        ends+=("$name: done, $OUT/$name/tables.md")
        if gone=$(grep "GIVEN UP\|LEFT OUT" "$OUT/$name.out" | cut -c1-200); then
            ends+=("$gone")
            status=1
        fi
    else
        ends+=("$name: FAILED, the end of $OUT/$name.out says why")
        status=1
    fi
}

# The readers of phase 1 take a file and not a directory, and print their log.
readers() {
    local name=readers
    work=$(mktemp -d "${WORK_IN:-/dev/shm}/lasrust-readers-XXXXXX")
    mkdir "$OUT/$name"
    if cp "$TILES/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz" "$work" &&
        LASR_IMAGE=${LASR_IMAGE:-lasr-rs-reference:c16f7aa9} PARTS="setup selftest checks series paired" \
            tools/bench/readers.sh "$work/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz" \
            /opt/lasr/rlib /usr/local/bin "${ROUNDS:-7}" >"$OUT/$name/readers.log" 2>&1 &&
        { sed 's/^/Machine: /; s/$/\n/' "$OUT/machine.txt" &&
            python3 tools/bench/readers.py "$OUT/$name/readers.log"; } >"$OUT/$name/tables.md"; then
        ends+=("$name: done, $OUT/$name/tables.md")
    else
        ends+=("$name: FAILED, the end of $OUT/$name/readers.log says why")
        status=1
    fi
    rm -rf "$work"
}

# The replay (QR-4) counts requests, and passed: it is not timed.
export NO_REPLAY=1
for one in "${pieces[@]}"; do
    echo "$one: begun at $(date -u -Is)"
    case $one in
    exits)
        # QR-6 needs one thread and 16 in the same round.
        parts="cells raster memory remote"
        [ -z "${OFFLINE:-}" ] || parts="cells raster memory"
        LEAN=1 THREADS="1 16" measure exits-program whole "$parts"
        measure exits-terrain terrain_time "dtm trees"
        LEAN=1 CHECKED=$CHECKED measure exits-engine engine "tile memory"
        ;;
    readers) readers ;;
    tiles) CHECKED=$CHECKED measure tiles engine "tiles" ;;
    raster)
        THREADS=8 measure raster-8 whole "cells raster"
        THREADS="1 16" measure raster-points whole "cells raster"
        ;;
    surfaces) measure surfaces terrain_time "surfaces ground noise" ;;
    terrain) measure terrain terrain_time "tiles" ;;
    copc) measure copc copc "tile" ;;
    copc-orders) measure copc-orders copc "orders" ;;
    numbers)
        CHECKED="" UNCHECKED=1 OCTREE=$OCTREE ROUNDS=${ROUNDS:-3} measure numbers engine "most split"
        ;;
    rest) CHECKED="" UNCHECKED=1 measure rest engine "fine beyond small look" ;;
    second) measure second whole "second" ;;
    hosts)
        read -ra host_args <<<"${HOST_ARGS:-}"
        mkdir "$OUT/hosts"
        if python3 tools/bench/hosts.py run "$OUT/hosts/hosts.log" "${host_args[@]}" 2>&1 | tee -i "$OUT/hosts.out" &&
            python3 tools/bench/hosts.py tables "$OUT/hosts/hosts.log" >"$OUT/hosts/tables.md"; then
            ends+=("hosts: done, $OUT/hosts/tables.md")
        else
            ends+=("hosts: FAILED, the end of $OUT/hosts.out says why")
            status=1
        fi
        ;;
    esac
    left=("${left[@]:1}")
done
printf '%s\n' "ended at $(date -u -Is)" "${ends[@]}"
exit $status
