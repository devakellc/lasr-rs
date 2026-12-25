#!/usr/bin/env bash
# Every measurement of record that is still to be made, one after the other
# (docs/benchmarks.md, "The night of the measurements").
# STILL OWED: the piece `exits` was never run from end to end, on no tiles. Before the
# first run of record, on the same evening and with the owner's word, comes a trial of it
# on cut tiles, with ROUNDS=1 PASSES=1 OFFLINE=1, whose tables.md are looked at.
#
#   sg docker -c 'tools/bench/night.sh OUT [TILES]'
#
# First it looks at what the measurements need, and builds, so that what is missing is
# said in the first minutes. Then come the PIECES, each into a directory of OUT with its
# name. Each stands for itself and takes two hours at most, or without PIECES the first
# alone, which has all that the exits of the phases 2a to 4 ask for:
#
# - exits: the raster of the four tiles on 1 and 16 threads (QR-3, QR-6), the memory
#   (QR-7), the remote query (QR-5), the DTM (phase 3), the tree tops (phase 4) and one tile
#   through the engine (QR-1, QR-2). It needs CHECKED, the log of an earlier comparison of
#   the points by the same commit, which can be made at any hour, whatever others do:
#
#     sg docker -c 'CPUS=0-7 ROUNDS=0 NO_REPLAY=1 PARTS="tile tiles" tools/bench/engine.sh CHECK'
#     sg docker -c 'CHECKED=CHECK/engine.log tools/bench/night.sh OUT'
#
# In no piece: the time of COPC files beside lasR (D370); docs/benchmarks.md says so.
#
# No exit asks for the others, which can run on any other day:
#
# - tiles: tools/bench/engine.sh, the four tiles through the engine;
# - raster: tools/bench/whole.sh, the raster on 8 threads, and with points on 1 and 16;
# - surfaces: tools/bench/terrain_time.sh, canopy models, the classes of ground and noise;
# - terrain: tools/bench/terrain_time.sh, the DTM and the heights of the four tiles in chunks;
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
# are, HOST_ARGS to hosts.py, and OFFLINE=1 leaves the public datasets out.
set -euo pipefail

if [ $# -lt 1 ]; then
    sed -n '2,/^set -/{/^#/p}' "$0" >&2
    exit 2
fi
mkdir "$1"
OUT=$(cd "$1" && pwd)
TILES=${2:-${LASR_RS_DATA:?set it, or give the directory of the tiles}/benchmark}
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
    [[ " exits tiles raster surfaces terrain numbers rest second hosts " == *" $one "* ]] || missing "no piece $one"
done
[ -z "$(git status --porcelain)" ] || missing "commit first, a measurement of record names its commit"
if [[ " ${pieces[*]} " =~ " "(exits|tiles)" " ]]; then
    [ -n "${CHECKED:-}" ] || missing "no CHECKED, the log of a comparison of the points by this commit"
    python3 tools/bench/engine.py checked "$CHECKED" --data "$TILES" || missing "the points were not compared for this"
fi
if [[ " ${pieces[*]} " == *" numbers "* ]]; then
    [ -f "${OCTREE:-}" ] || missing "no OCTREE, the four tiles as one COPC file"
fi
for tile in 502378 502379 503378 503379; do
    [ -f "$TILES/USGS_LPC_CA_NorthCoastRanges_B23_$tile.laz" ] || missing "no tile $tile in $TILES"
done
for image in "${LASR_IMAGE:-lasr-rs-reference:c16f7aa9}" "${LASR_EPT_IMAGE:-lasr-rs-ept:67b1cb14}"; do
    timeout 60 docker image inspect "$image" >/dev/null 2>&1 || missing "no image $image, or docker cannot be used"
done
timeout 180 docker run --rm --network none "${LASR_IMAGE:-lasr-rs-reference:c16f7aa9}" true ||
    missing "docker started no container within three minutes"
[ "$(df --output=avail -B1M "$OUT" | tail -1)" -ge 6000 ] || missing "less than 6 GB free on the disk"
[ "$(df --output=avail -B1M /dev/shm | tail -1)" -ge 6000 ] || missing "less than 6 GB free in /dev/shm"
[ "$(awk '/^MemAvailable/ { print int($2 / 1024) }' /proc/meminfo)" -ge 24000 ] ||
    missing "less than 24 GB of memory available, 6 of them for /dev/shm"
if [ -z "${OFFLINE:-}" ] && [[ " ${pieces[*]} " =~ " "(exits|second|hosts)" " ]]; then
    for dataset in s3-us-west-2.amazonaws.com/usgs-lidar-public/AZ_BrawleyRillito_TL_2018 \
        noaa-nos-coastal-lidar-pds.s3.amazonaws.com/entwine/geoid12b/10418; do
        curl -sfI --max-time 20 -o /dev/null "https://$dataset/ept.json" ||
            missing "the dataset $dataset does not answer"
    done
fi
[ -d "${LASR_RS_DATA:-}/replay" ] || echo "without the replay (QR-4): no \$LASR_RS_DATA/replay" >&2

cargo build --release -p lasr-cli -p lasr-engine -p lasr-io --examples --bins
cargo test --release -p lasr-engine --test runs --no-run
cargo test --release -p lasr-io --lib --no-run

status=0
ends=()

# measure NAME SCRIPT PARTS: a script into its own directory. One that fails keeps no
# other from running.
measure() {
    local name=$1 script=$2 parts=$3 gone
    if PARTS=$parts "tools/bench/$script.sh" "$OUT/$name" "$TILES" 2>&1 | tee "$OUT/$name.out"; then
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
    tiles) CHECKED=$CHECKED measure tiles engine "tiles" ;;
    raster)
        THREADS=8 measure raster-8 whole "cells raster"
        THREADS="1 16" measure raster-points whole "cells raster"
        ;;
    surfaces) measure surfaces terrain_time "surfaces ground noise" ;;
    terrain) measure terrain terrain_time "tiles" ;;
    numbers)
        CHECKED="" UNCHECKED=1 OCTREE=$OCTREE ROUNDS=${ROUNDS:-3} measure numbers engine "most split"
        ;;
    rest) CHECKED="" UNCHECKED=1 measure rest engine "fine beyond small look" ;;
    second) measure second whole "second" ;;
    hosts)
        read -ra host_args <<<"${HOST_ARGS:-}"
        mkdir "$OUT/hosts"
        if python3 tools/bench/hosts.py run "$OUT/hosts/hosts.log" "${host_args[@]}" 2>&1 | tee "$OUT/hosts.out" &&
            python3 tools/bench/hosts.py tables "$OUT/hosts/hosts.log" >"$OUT/hosts/tables.md"; then
            ends+=("hosts: done, $OUT/hosts/tables.md")
        else
            ends+=("hosts: FAILED, the end of $OUT/hosts.out says why")
            status=1
        fi
        ;;
    esac
done
printf '%s\n' "ended at $(date -u -Is)" "${ends[@]}"
exit $status
