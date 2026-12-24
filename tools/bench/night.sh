#!/usr/bin/env bash
# Every measurement of record that is still to be made, one after the other
# (docs/benchmarks.md, "The night of the measurements"):
#
#   sg docker -c 'tools/bench/night.sh OUT [TILES]'
#
# First it looks at what the measurements need, and builds, so that what is missing is
# said in the first minutes. Then OUT/engine is that of tools/bench/engine.sh and
# OUT/whole that of tools/bench/whole.sh, and OUT/hosts.md comes from tools/bench/hosts.py,
# which needs no quiet machine and comes last. One that fails, as when others use the
# machine, does not keep the other from running; the last lines say how each ended.
# OUT must not exist yet. For a trial, ENGINE_PARTS and WHOLE_PARTS are the PARTS of the
# two, ROUNDS, PASSES and CPUS go to them as they are, and HOST_ARGS to hosts.py.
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
    docker image inspect "$image" >/dev/null 2>&1 || missing "no image $image, or docker cannot be used"
done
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
for one in engine whole; do
    [ "$one" = engine ] && parts=${ENGINE_PARTS:-} || parts=${WHOLE_PARTS:-}
    echo "$one: begun at $(date -u -Is)"
    if PARTS=$parts "tools/bench/$one.sh" "$OUT/$one" "$TILES" 2>&1 | tee "$OUT/$one.out"; then
        ends+=("$one: done, $OUT/$one/tables.md")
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
