#!/usr/bin/env bash
# Runs the measurements of P0-6 (the remote stack) recorded in
# docs/benchmarks.md and prints their raw results; spikes/tables_p06.py
# computes the tables from them.
#
#   spikes/run_p06.sh RLIB_REF RLIB_PEA > spikes/results/p0-6.log 2>&1
#
# RLIB_REF is the private R library holding lasR built at the reference
# commit, RLIB_PEA the one holding lasR built from the branch
# parallel-ept-acquisition; both absolute paths, since the script works in
# its own directory. PARTS selects the parts, "setup check sweep lasr sign
# depcost" by default; setup builds the programs, which the others need.
# The parts lasrwarm, edges, threads and tlsroots were added after the first
# run, to answer a review (docs/benchmarks.md, P0-6); they are not in the
# default list. Times are UTC; paths under $LASR_RS_DATA are printed as
# such.
# REPS rounds of the sweep (default 3); PDAL runs in the first PDAL_ROUNDS
# (default 2). Every program runs on the CPUs of CPUS (default 16-31, the
# efficiency cores of the development machine: see docs/benchmarks.md).
#
# Each pass over the query downloads about 391 MB from a public bucket: the
# default parts download about 13 GB. Nothing is kept on disk; temporary
# files go to spikes/target/p06.
set -euo pipefail

RLIB_REF=$1
RLIB_PEA=$2
REPS=${REPS:-3}
PDAL_ROUNDS=${PDAL_ROUNDS:-2}
CPUS=${CPUS:-16-31}
URL=https://s3-us-west-2.amazonaws.com/usgs-lidar-public/AZ_BrawleyRillito_TL_2018/ept.json
# The rectangle of lasR's EPT benchmark: 6,361 m by 6,361 m (10,000 acres)
# centred in boundsConforming, EPSG:3857.
XMIN=-12416511.5
YMIN=3755441.5
XMAX=-12410150.5
YMAX=3761802.5
RECT=$XMIN,$YMIN,$XMAX,$YMAX
EXPECT=58636837
TILES=1592
cd "$(dirname "$0")"
TMP=$PWD/target/p06/tmp
mkdir -p "$TMP"

# The time, the load average and the busy share of each online CPU over one
# second, before a run.
header() {
    load=$(
        a=$(grep '^cpu[0-9]' /proc/stat)
        sleep 1
        b=$(grep '^cpu[0-9]' /proc/stat)
        printf '%s\n%s\n' "$a" "$b" | awk '
            { c = substr($1, 4) + 0
              busy = $2 + $3 + $4 + $7 + $8 + $9; total = busy + $5 + $6
              if (c in t0) printf "%d:%d%% ", c,
                  100 * (busy - b0[c]) / (total - t0[c] + 1e-9)
              else { b0[c] = busy; t0[c] = total } }'
    )
    echo "== $1 at $(date -u -Is)"
    echo "   load average: $(cut -d' ' -f1-3 /proc/loadavg | sed 's/ /, /g')" \
        "nice=$(ps -o ni= -p $$ | tr -d ' ')"
    commit
    echo "   busy before: $load"
}

# The fetcher: $1 connections, $2 decoding threads (0: fetch only), $3 label,
# then more options.
fetch() {
    local n=$1 d=$2 label=$3
    shift 3
    taskset -c "$CPUS" /usr/bin/time -f "TIME %e %U %S %M" \
        target/release/ept_fetch "$URL" --rect "$RECT" --connections "$n" \
        --decode "$d" --expect "$EXPECT" --expect-tiles "$TILES" \
        --label "$label" "$@" 2>&1
}

# PDAL's EPT reader with `requests` $1, the pipeline of lasR's benchmark
# (benchmarks/ept/ept_pdal_compare.sh): readers.ept and filters.stats, the
# count taken from the metadata of filters.stats.
pdal_run() {
    local n=$1 pipeline=$TMP/pdal-$1.json meta=$TMP/pdal-$1.meta.json
    cat > "$pipeline" <<EOF
{"pipeline": [
  {"type": "readers.ept", "filename": "$URL",
   "bounds": "([$XMIN, $XMAX], [$YMIN, $YMAX])", "requests": $n},
  {"type": "filters.stats"}
]}
EOF
    local start end
    start=$(date +%s.%N)
    taskset -c "$CPUS" /usr/bin/time -f "TIME %e %U %S %M" \
        pdal pipeline "$pipeline" --metadata "$meta" 2>&1
    end=$(date +%s.%N)
    local count
    count=$(python3 -I -c '
import json, sys
m = json.load(open(sys.argv[1]))
print(m["stages"]["filters.stats"]["statistic"][0]["count"])' "$meta")
    rm -f "$meta" "$pipeline"
    echo "RESULT pdal requests=$n wall_s=$(awk -v a="$start" -v b="$end" \
        'BEGIN { printf "%.3f", b - a }') npoints=$count"
    if [ "$count" != "$EXPECT" ]; then
        echo "CHECK FAIL pdal requests=$n: $count points, expected $EXPECT"
        exit 2
    fi
}

# A path with the data directory written as $LASR_RS_DATA.
shown() {
    if [ -n "${LASR_RS_DATA:-}" ]; then
        echo "${1/#$LASR_RS_DATA/\$LASR_RS_DATA}"
    else
        echo "$1"
    fi
}

# lasR: $1 library, $2 strategy, $3 threads, $4 mode (query or warmup: the
# warm-up alone, with the same strategy). GDAL prints its network
# statistics, every request of the process, when R exits; gdal_stats.py
# shortens them to their totals and a summary per kind of file.
lasr_run() {
    local out mode=${4:-query}
    out=$(CPL_VSIL_SHOW_NETWORK_STATS=YES taskset -c "$CPUS" \
        /usr/bin/time -f "TIME %e %U %S %M" \
        Rscript lasr/ept.R "$1" "$URL" "$XMIN" "$YMIN" "$XMAX" "$YMAX" "$2" "$3" "$mode" 2>&1 |
        python3 -I gdal_stats.py)
    echo "$out"
    if [ "$mode" = query ] && ! grep -q "^RESULT lasr .* npoints=$EXPECT " <<< "$out"; then
        echo "CHECK FAIL lasr $2 $3: not $EXPECT points"
        exit 2
    fi
}

setup() {
    echo "== setup at $(date -u -Is)"
    echo "COMMIT $(git rev-parse HEAD) dirty=$(git status --porcelain | wc -l)"
    echo "CPU $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2)" \
        "online=$(cat /sys/devices/system/cpu/online)"
    echo "SYSTEM $(uname -sr) memory_kb=$(awk '/MemTotal/ {print $2}' /proc/meminfo)"
    echo "RUST $(rustc -V)"
    for c in ureq rustls aws-lc-rs aws-lc-sys laz rayon serde_json; do
        echo "CRATE $c $(grep -A1 "^name = \"$c\"" Cargo.lock | sed -n 's/version = //p' | tr -d '"')"
    done
    echo "R $(Rscript -e 'cat(R.version.string)')"
    for lib in "$RLIB_REF" "$RLIB_PEA"; do
        echo "LASR $(Rscript -e "cat(as.character(packageVersion('lasR', lib.loc = '$lib')))") in $(shown "$lib")"
    done
    echo "GDAL $(gdal-config --version 2>/dev/null || echo unknown)"
    echo "PDAL $(pdal --version 2>&1 | grep -m1 pdal)"
    echo "CURL $(curl -V | head -n 1)"
    # The link: speed of the interface of the default route, and five
    # requests for ept.json: name lookup, TCP connected, TLS done, first
    # byte, end, in seconds.
    dev=$(ip route show default | awk '{print $5; exit}')
    echo "LINK interface_speed_mbps=$(cat "/sys/class/net/$dev/speed" 2>/dev/null || echo unknown)"
    for i in 1 2 3 4 5; do
        echo "PING $(curl -s -o /dev/null -w \
            'lookup=%{time_namelookup} connect=%{time_connect} tls=%{time_appconnect} first_byte=%{time_starttransfer} total=%{time_total} http=%{http_version}' \
            "$URL")"
    done
    cargo build --release --quiet
}

# One pass with decoding at 16 connections that checks the count, prints
# the hierarchy files and every tile with its size: the data of the tables
# of sizes and of QR-4.
check() {
    header "check"
    fetch 16 16 check --tiles 1
}

# REPS rounds; each runs every setting once, in an order that turns by
# three places from one round to the next.
sweep() {
    for r in $(seq 1 "$REPS"); do
        settings=(f1 f2 f4 f8 f16 f32 f64 d16 d64)
        if [ "$r" -le "$PDAL_ROUNDS" ]; then
            settings+=(p4 p16)
        fi
        n=${#settings[@]}
        for i in $(seq 0 $((n - 1))); do
            s=${settings[$(((i + 3 * (r - 1)) % n))]}
            header "sweep $s round=$r"
            case $s in
            f*) fetch "${s#f}" 0 "$s-r$r" ;;
            d*) fetch "${s#d}" 16 "$s-r$r" ;;
            p*) pdal_run "${s#p}" ;;
            esac
        done
    done
}

# Each query process is preceded by a process that runs its warm-up alone,
# with the same strategy, whose requests are subtracted from the query's.
lasr() {
    lasrwarm
    header "lasr ref default"
    lasr_run "$RLIB_REF" default 1
    header "lasr pea concurrent_files 16"
    lasr_run "$RLIB_PEA" concurrent_files 16
}

# The warm-ups alone, with the strategies of the query runs. The first run
# of this script ran them with the default strategy ("lasr warmup ref" and
# "lasr warmup pea" in its log), which is not the strategy of the branch's
# query run.
lasrwarm() {
    header "lasr warmup ref default"
    lasr_run "$RLIB_REF" default 1 warmup
    header "lasr warmup pea concurrent_files 16"
    lasr_run "$RLIB_PEA" concurrent_files 16 warmup
}

# The thread counts lasR sees on the CPUs of the runs and on all CPUs.
threads() {
    header "threads"
    for lib in "$RLIB_REF" "$RLIB_PEA"; do
        for cpus in "$CPUS" "$(cat /sys/devices/system/cpu/online)"; do
            echo "THREADS lib=$(shown "$lib") cpus=$cpus $(taskset -c "$cpus" Rscript -e \
                "suppressMessages(library(lasR, lib.loc = '$lib')); cat(sprintf('ncores=%d half_cores=%d', ncores(), half_cores()))")"
        done
    done
}

# The points on each edge of the rectangle: the fetcher decodes the tiles
# that touch each edge, a degenerate rectangle, and counts the points on it
# (edges included, so the corners count on two edges).
edges() {
    for edge in west south east north; do
        case $edge in
        west) r=$XMIN,$YMIN,$XMIN,$YMAX ;;
        east) r=$XMAX,$YMIN,$XMAX,$YMAX ;;
        south) r=$XMIN,$YMIN,$XMAX,$YMIN ;;
        north) r=$XMIN,$YMAX,$XMAX,$YMAX ;;
        esac
        header "edge $edge"
        taskset -c "$CPUS" /usr/bin/time -f "TIME %e %U %S %M" \
            target/release/ept_fetch "$URL" --rect "$r" --connections 16 \
            --decode 16 --label "edge-$edge" 2>&1
    done
}

# What the alternatives for IO-16 (bundled roots and SSL_CERT_FILE) and the
# minimal binaries pull in, per target, without building them.
tlsroots() {
    ./depcost.sh trees
}

commit() {
    echo "COMMIT $(git rev-parse HEAD) dirty=$(git status --porcelain | wc -l)"
}

# Signature Version 4 against MinIO in a container: a private bucket, an
# unsigned and a signed ranged GET, keys that need encoding, signed lists.
sign() {
    header "sign"
    local image=bitnamilegacy/minio:latest name=p06-minio
    echo "IMAGE $(docker image inspect "$image" --format '{{index .RepoDigests 0}}')"
    echo "MINIO $(docker run --rm --entrypoint minio "$image" --version | head -n 1)"
    docker run -d --name "$name" -p 127.0.0.1:19000:9000 \
        -e MINIO_ROOT_USER=p06access -e MINIO_ROOT_PASSWORD=p06-secret-key-0123 \
        "$image" > /dev/null
    trap 'docker rm -f p06-minio > /dev/null 2>&1 || true' EXIT
    for _ in $(seq 1 60); do
        curl -s -o /dev/null -w '%{http_code}' \
            http://127.0.0.1:19000/minio/health/live | grep -q 200 && break
        sleep 1
    done
    target/release/s3_sign http://127.0.0.1:19000 p06access p06-secret-key-0123 \
        p06-private object.bin
    docker rm -f "$name" > /dev/null
    trap - EXIT
    echo "CONTAINER removed"
}

depcost() {
    ./depcost.sh 3
}

for part in ${PARTS:-setup check sweep lasr sign depcost}; do
    "$part"
done
echo "== done at $(date -u -Is)"
