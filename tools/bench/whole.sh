#!/usr/bin/env bash
# The measurements that end phase 2b (plan P2b-4, docs/benchmarks.md): `lasrust run`
# beside lasR, for QR-3 and QR-5 to QR-7:
#
#   sg docker -c 'tools/bench/whole.sh OUT [TILES]'
#
# TILES holds the four benchmark tiles, $LASRUST_DATA/benchmark by default. It needs
# the machine alone, 5 GB in /dev/shm, or the directory WORK_IN, where the tiles are copied and the outputs
# written, 15 GB of memory, the network for the parts `remote` and `second`, which fetch
# about 5 and 2 GB, and docker with two images: that of tools/reference, and that of
# tools/bench/lasr-ept, which has the lasR that QR-5 is held against.
#
# It writes OUT/whole.log, the log of tools/bench/whole.py, and OUT/tables.md. OUT
# must not exist yet. The parts, what they do, and the rule for a disturbed round are
# in tools/bench/whole.py; PARTS="cells raster", ROUNDS and CPUS are as for
# tools/bench/engine.sh, and THREADS="1 16" runs those numbers of threads alone.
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
trap 'trap "" INT; [ ! -f "$OUT/whole.log" ] || echo "what was measured until then: python3 tools/bench/whole.py tables --cut $OUT/whole.log" >&2; echo "stopped by hand; to begin again, give another OUT" >&2; exit 130' INT
TILES=${2:-${LASRUST_DATA:?set it, or give the directory of the tiles}/benchmark}
TILES=$(cd "$TILES" && pwd)
cd "$(dirname "$0")/../.."
# NOTHING=1, by tools/bench/machine.py: begin and end, build and measure nothing.
if [ -z "${NOTHING:-}" ] && [ -n "$(git status --porcelain)" ]; then
    echo "commit first: a measurement of record names its commit" >&2
    exit 2
fi
read -ra parts <<<"${PARTS:-cells raster memory remote second}"
for image in "${LASR_IMAGE:-lasr-rs-reference:c16f7aa9}" "${LASR_EPT_IMAGE:-lasr-rs-ept:67b1cb14}"; do
    timeout 60 docker image inspect "$image" >/dev/null
done
[ -n "${NOTHING:-}" ] || cargo build --release -p lasrust-cli
[ -n "${NOTHING:-}" ] || cargo build --release -p lasrust-engine --example compute
WORK=$(mktemp -d "${WORK_IN:-/dev/shm}"/lasrust-whole-XXXXXX)
trap 'rm -rf "$WORK"' EXIT
cp "$TILES"/USGS_LPC_CA_NorthCoastRanges_B23_{502378,502379,503378,503379}.laz "$WORK"

python3 tools/bench/whole.py run "$OUT/whole.log" ${NOTHING:+--nothing} --data "$WORK" --parts "${parts[@]}" \
    --rounds "${ROUNDS:-7}" --passes "${PASSES:-5}" ${THREADS:+--threads $THREADS} ${CPUS:+--cpus "$CPUS"} ${LEAN:+--lean}
python3 tools/bench/whole.py tables "$OUT/whole.log" >"$OUT/tables.md"
echo "done: $OUT/tables.md"
