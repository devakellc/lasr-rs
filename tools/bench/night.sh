#!/usr/bin/env bash
# Every measurement of record that is still to be made, one after the other
# (docs/benchmarks.md, "The night of the measurements"):
#
#   sg docker -c 'tools/bench/night.sh OUT [TILES]'
#
# First it looks at what the measurements need, and builds, so that what is missing is
# said in the first minutes. Then come the PIECES, each into a directory of OUT with its
# name. Each takes two hours at most and stands for itself, so that a shorter
# gap in the work of the machine is of use too; those that PIECES names, or without it
# the first seven, which take some ten hours:
#
# - engine: tools/bench/engine.sh, one tile, the four and the memory;
# - raster: tools/bench/whole.sh, the raster of the four tiles beside lasR on 1 and 16
#   threads, and raster8: the same on 8;
# - remote: tools/bench/whole.sh, the memory of the raster and the remote queries;
# - dtm: tools/bench/terrain.sh, the ground's surface, heights and canopy models;
# - ground: tools/bench/terrain.sh, the classes of ground and noise;
# - terrain: tools/bench/terrain.sh, the DTM and the heights of the four tiles in chunks;
# - rest: the other parts of tools/bench/engine.sh, for its numbers;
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
cd "$(dirname "$0")/../.."
read -ra pieces <<<"${PIECES:-engine raster raster8 remote dtm ground terrain}"

missing() {
    echo "not begun: $1" >&2
    rmdir "$OUT"
    exit 2
}
for one in "${pieces[@]}"; do
    [[ " engine raster raster8 remote dtm ground terrain rest hosts " == *" $one "* ]] || missing "no piece $one"
done
[ -z "$(git status --porcelain)" ] || missing "commit first, a measurement of record names its commit"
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
if [ -z "${OFFLINE:-}" ] && [[ " ${pieces[*]} " =~ " "(remote|hosts)" " ]]; then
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
for one in "${pieces[@]}"; do
    unset UNCHECKED NO_REPLAY THREADS
    echo "$one: begun at $(date -u -Is)"
    case $one in
    engine) script=engine parts="tile tiles memory" ;;
    raster)
        # QR-6 needs one thread and 16 in the same round.
        script=whole parts="cells raster"
        export THREADS="1 16"
        ;;
    raster8)
        script=whole parts="cells raster"
        export THREADS=8
        ;;
    remote)
        # The memory has a verdict only when the cells are lasR's; last, so that what
        # comes before is measured whatever they are.
        script=whole parts="memory remote second cells"
        [ -z "${OFFLINE:-}" ] || parts="memory cells"
        ;;
    dtm) script=terrain parts="dtm surfaces" ;;
    ground) script=terrain parts="ground noise" ;;
    terrain) script=terrain parts="tiles" ;;
    rest)
        script=engine parts="most fine beyond small look"
        # The piece `engine` compares the points of the same program, and has the replay.
        export UNCHECKED=1 NO_REPLAY=1
        ;;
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
        continue
        ;;
    esac
    if PARTS=$parts "tools/bench/$script.sh" "$OUT/$one" "$TILES" 2>&1 | tee "$OUT/$one.out"; then
        ends+=("$one: done, $OUT/$one/tables.md")
        if gone=$(grep "GIVEN UP\|LEFT OUT" "$OUT/$one.out" | cut -c1-200); then
            ends+=("$gone")
            status=1
        fi
    else
        ends+=("$one: FAILED, the end of $OUT/$one.out says why")
        status=1
    fi
done
printf '%s\n' "ended at $(date -u -Is)" "${ends[@]}"
exit $status
