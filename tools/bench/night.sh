#!/usr/bin/env bash
# Every measurement of record that is still to be made, one after the other
# (docs/benchmarks.md, "The night of the measurements"):
#
#   sg docker -c 'tools/bench/night.sh OUT [TILES]'
#
# First it looks at what the measurements need, and builds, so that what is missing is
# said in the first minutes. What the requirements ask comes first: OUT/engine is that of
# tools/bench/engine.sh with the tiles and the memory, OUT/whole that of
# tools/bench/whole.sh. OUT/rest has the other parts of engine.sh, for its numbers, and
# OUT/hosts.md comes from tools/bench/hosts.py, which needs no quiet machine. One that
# fails, as when others use the machine, does not keep the others from running, and a
# process that hangs is ended within the hour; the last lines say how each ended.
# OUT must not exist yet. For a trial, ENGINE_PARTS, WHOLE_PARTS and REST_PARTS are the
# PARTS of the three, ROUNDS, PASSES and CPUS go to them as they are, and HOST_ARGS to
# hosts.py.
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

missing() {
    echo "not begun: $1" >&2
    rmdir "$OUT"
    exit 2
}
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
for dataset in s3-us-west-2.amazonaws.com/usgs-lidar-public/AZ_BrawleyRillito_TL_2018 \
    noaa-nos-coastal-lidar-pds.s3.amazonaws.com/entwine/geoid12b/10418; do
    curl -sfI --max-time 20 -o /dev/null "https://$dataset/ept.json" ||
        missing "the dataset $dataset does not answer"
done
[ -d "${LASR_RS_DATA:-}/replay" ] || echo "without the replay (QR-4): no \$LASR_RS_DATA/replay" >&2

cargo build --release -p lasr-cli -p lasr-engine -p lasr-io --examples --bins
cargo test --release -p lasr-engine --test runs --no-run
cargo test --release -p lasr-io --lib --no-run

status=0
for one in engine whole rest; do
    unset UNCHECKED NO_REPLAY
    script=$one
    case $one in
    engine) parts=${ENGINE_PARTS:-tile tiles memory} ;;
    whole) parts=${WHOLE_PARTS:-} ;;
    rest)
        parts=${REST_PARTS:-most fine beyond small look}
        script=engine
        # The first run compared the points of the same program, and has the replay.
        export UNCHECKED=1 NO_REPLAY=1
        ;;
    esac
    echo "$one: begun at $(date -u -Is)"
    if PARTS=$parts "tools/bench/$script.sh" "$OUT/$one" "$TILES" 2>&1 | tee "$OUT/$one.out"; then
        ends+=("$one: done, $OUT/$one/tables.md")
        gone=$(grep "GIVEN UP" "$OUT/$one.out" | cut -c1-200) && ends+=("$gone") && status=1
    else
        ends+=("$one: FAILED, the end of $OUT/$one.out says why")
        status=1
    fi
done
echo "hosts: begun at $(date -u -Is)"
read -ra host_args <<<"${HOST_ARGS:-}"
if python3 tools/bench/hosts.py run "$OUT/hosts.log" "${host_args[@]}" 2>&1 | tee "$OUT/hosts.out"; then
    ends+=("hosts: done, $OUT/hosts.md")
else
    ends+=("hosts: FAILED, the end of $OUT/hosts.out says why")
    status=1
fi
python3 tools/bench/hosts.py tables "$OUT/hosts.log" >"$OUT/hosts.md" || status=1
printf '%s\n' "ended at $(date -u -Is)" "${ends[@]}"
exit $status
