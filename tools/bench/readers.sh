#!/usr/bin/env bash
# Measures the readers of lasr-io beside lasR, for QR-1 and QR-2 (plan P1-11),
# and prints raw results; tools/bench/readers.py computes the tables from them.
#
#   tools/bench/readers.sh FILE RLIB LASTOOLS [REPS] > NAME.log 2>&1
#
# FILE is a LAZ file, on a memory file system for a measurement of record; RLIB
# the private R library that holds the lasR build to compare with; LASTOOLS the
# directory of the LAStools binary las2las64; all absolute paths. The reference
# records are written next to FILE, with the extension .las: every run is
# checked against them. REPS rounds (default 7) follow the untimed runs.
#
# It measures what P0-4, P0-7 and P1-0 measured (docs/benchmarks.md): the same
# lasR program (spikes/lasr/decode.R), CPU sets, untimed runs and rounds.
# PARTS selects the parts to run, "setup selftest series paired batches" by
# default:
#
# - setup: the versions, the builds, the reference records;
# - selftest: a reader that reads nothing must be stopped by the checks;
# - series: the readers, then lasR, REPS rounds in one process, for 1, 4, 8 and
#   16 threads, and the readers with 14, one per online performance core: the
#   rates, and the ratio of QR-2 from the rounds of the readers;
# - paired: REPS rounds, each a process of the readers and one of lasR one
#   after the other, for 1, 4, 8 and 16 threads: the ratio of QR-1;
# - batches: the reference, an uncompressed file, by sizes of batch, for 1 and
#   16 threads (the plan's note on EN-40);
# - decoder: rounds that pair the readers with the decoder of phase 0
#   (spikes/src/bin/decode.rs), which reads point format 6 only; not run by
#   default.
#
# The CPU sets are those of the development machine, an i9-14900K on which
# logical CPUs 0 to 15 are the performance cores and 4 and 5 are offline. THREADS
# replaces "1 4 8 16", and CPUS, a list for taskset, every set: for a trial.
set -euo pipefail

if [ $# -lt 3 ]; then
    sed -n '2,33p' "$0" >&2
    exit 2
fi
FILE=$1
RLIB=$2
LASTOOLS=$3
REPS=${4:-7}
REFERENCE=${FILE%.laz}.las
THREADS=${THREADS:-1 4 8 16}
cd "$(dirname "$0")/../.."
READERS=target/release/examples/readers

cpus() {
    if [ -n "${CPUS:-}" ]; then
        echo "$CPUS"
        return
    fi
    case $1 in
    1) echo 0 ;;
    4) echo 0,2,6,8 ;;
    8) echo 0-2,6,8,10,12,14 ;;
    *) echo 0-15 ;;
    esac
}

# The time, the load average and the busy share of the performance cores over
# one second, before a series.
header() {
    busy=$(
        a=$(grep '^cpu[0-9]' /proc/stat)
        sleep 1
        b=$(grep '^cpu[0-9]' /proc/stat)
        printf '%s\n%s\n' "$a" "$b" | awk '
            { c = substr($1, 4) + 0; if (c > 15) next
              busy = $2 + $3 + $4 + $7 + $8 + $9; total = busy + $5 + $6
              if (c in t0) printf "%d:%d%% ", c,
                  100 * (busy - b0[c]) / (total - t0[c] + 1e-9)
              else { b0[c] = busy; t0[c] = total } }'
    )
    echo "== $2 threads=$1 cpus=$(cpus "$1") at $(date -u -Is)"
    echo "   load average: $(cut -d' ' -f1-3 /proc/loadavg | sed 's/ /, /g')"
    echo "   busy before: $busy"
}

readers() {
    t=$1
    shift
    taskset -c "$(cpus "$t")" "$READERS" "$FILE" \
        --reference "$REFERENCE" --threads "$t" "$@"
}

# lasR colours its warnings, and what ends the colour starts the next line, a
# line of results at 16 threads: the colours are taken out.
lasr() {
    taskset -c "$(cpus "$1")" Rscript spikes/lasr/decode.R "$RLIB" "$FILE" "$@" 2>&1 |
        sed 's/\x1b\[[0-9;]*m//g'
}

setup() {
    echo "== setup at $(date -u -Is)"
    echo "COMMIT $(git rev-parse HEAD) dirty=$(git status --porcelain | wc -l)"
    echo "CPU $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2)" \
        "online=$(cat /sys/devices/system/cpu/online)"
    echo "SYSTEM $(uname -sr) memory_kb=$(awk '/MemTotal/ {print $2}' /proc/meminfo)"
    echo "RUST $(rustc -V)"
    echo "LAZ $(grep -A1 'name = "laz"' Cargo.lock | tail -n 1)"
    echo "R $(Rscript -e 'cat(R.version.string)')"
    echo "LASR $(Rscript -e "cat(as.character(packageVersion('lasR', lib.loc = '$RLIB')))") in $(basename "$RLIB")"
    echo "DATA $(sha256sum "$FILE" | cut -d' ' -f1) $(basename "$FILE")"
    cargo build --release --quiet -p lasr-io --example readers
    "$LASTOOLS/las2las64" -i "$FILE" -o "$REFERENCE"
    echo "WRITTEN $(basename "$REFERENCE") by las2las64"
}

selftest() {
    if out=$(readers 1 --reps 1 --warmup 0 --variants noop-all 2>&1); then
        echo "SELFTEST a reader that reads nothing was not stopped by the checks"
        exit 1
    fi
    if ! grep -q "noop-all: wrong points: 0 read" <<< "$out"; then
        echo "SELFTEST failed: $out"
        exit 1
    fi
    echo "SELFTEST a reader that reads nothing is stopped by the checks"
}

series() {
    for t in $THREADS; do
        header "$t" "series, readers"
        readers "$t" --reps "$REPS" --variants load-all,load-zc,memory-all,memory-zc,stream-all
        header "$t" "series, lasR"
        lasr "$t" "$REPS"
        if [ "$t" = 16 ]; then
            header 14 "series, readers, one thread per online CPU"
            readers 14 --reps "$REPS" --variants load-all,load-zc,memory-all,memory-zc,stream-all
        fi
    done
}

# The lines of results of a command, each with its round before it. A command
# that fails, or that gives none, ends the script.
in_round() {
    round=$1
    shift
    out=$("$@") || {
        echo "$out"
        exit 1
    }
    grep '^RESULT' <<< "$out" | sed "s/^/ROUND $round /"
}

# Each process without untimed runs on the file, as in P0-4.
paired() {
    for t in $THREADS; do
        header "$t" "paired rounds"
        for ((i = 1; i <= REPS; i++)); do
            in_round "$i" readers "$t" --reps 1 --warmup 0 --variants load-all,stream-all
            in_round "$i" lasr "$t" 1 0 read,stream
        done
    done
}

batches() {
    for t in 1 16; do
        header "$t" "sizes of batch, uncompressed"
        for batch in 4096 16384 65536 262144 1048576; do
            taskset -c "$(cpus "$t")" "$READERS" "$REFERENCE" --threads "$t" \
                --reps "$REPS" --batch "$batch" --variants stream-all,stream-zc
        done
    done
}

decoder() {
    cargo build --release --quiet --manifest-path spikes/Cargo.toml
    for t in $THREADS; do
        header "$t" "paired with the decoder of phase 0"
        for ((i = 1; i <= REPS; i++)); do
            in_round "$i" readers "$t" --reps 1 --warmup 0 --variants memory-all,memory-zc
            in_round "$i" taskset -c "$(cpus "$t")" spikes/target/release/decode "$FILE" \
                --reference "$REFERENCE" --threads "$t" --reps 1 --warmup 0 \
                --variants load-all,load-zc
        done
    done
}

for part in ${PARTS:-setup selftest series paired batches}; do
    "$part"
done
echo "== done at $(date -u -Is)"
