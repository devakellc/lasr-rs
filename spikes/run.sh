#!/bin/sh
# Runs the measurements of P0-4 and P0-5 recorded in docs/benchmarks.md and
# prints their results.
#
#   spikes/run.sh FILE RLIB [REPS]
#
# FILE is the LAZ file, best on a memory file system; RLIB the private R
# library holding lasR built at the reference commit. REPS rounds (default
# 7) follow one untimed run of each variant. Set LASZIP to a LAStools
# laszip binary to add it as a reference. PARTS selects the parts to run,
# "p04 chunkapi p05" by default.
#
# The CPU sets are those of the development machine, an i9-14900K on which
# logical CPUs 0 to 15 are the performance cores (two per core) and 4 and 5
# are offline: see docs/benchmarks.md before using them elsewhere.
set -eu

FILE=$1
RLIB=$2
REPS=${3:-7}
cd "$(dirname "$0")"

cpus() {
    case $1 in
    1) echo 0 ;;
    4) echo 0,2,6,8 ;;
    8) echo 0-2,6,8,10,12,14 ;;
    14 | 16) echo 0-15 ;;
    esac
}

# The time, the load average and the busy share of each online CPU of the
# performance cores over one second, before a series.
header() {
    load=$(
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
    echo "== $2 threads=$1 cpus=$(cpus "$1") at $(date -Is)"
    echo "   $(uptime)"
    echo "   busy before: $load"
}

cargo build --release --quiet
cargo build --profile release-lto --quiet
RUSTFLAGS="-C target-cpu=x86-64-v3" \
    cargo build --release --quiet --target-dir target/x86-64-v3

p04() {
    # P0-4: decoding, laz and lasR on the same CPU sets.
    for t in 1 4 8 16; do
        header "$t" "P0-4 laz"
        taskset -c "$(cpus "$t")" target/release/decode "$FILE" \
            --threads "$t" --reps "$REPS"
        header "$t" "P0-4 lasR"
        taskset -c "$(cpus "$t")" Rscript lasr/decode.R "$RLIB" "$FILE" "$t" "$REPS"
    done
    header 14 "P0-4 laz, one thread per online CPU"
    taskset -c "$(cpus 14)" target/release/decode "$FILE" --threads 14 \
        --reps "$REPS" --variants chunks-all,chunks-zc,load-all,load-zc

    # P0-4, one thread, paired: each round runs laz, lasR and LAStools one after
    # the other, without untimed runs, so that each round gives the speed ratios
    # under the same load. Then the median over the rounds of each ratio, of the
    # wall times and of the CPU times.
    header 1 "P0-4 paired rounds"
    pairs=$(mktemp)
    i=1
    while [ "$i" -le "$REPS" ]; do
        {
            taskset -c "$(cpus 1)" target/release/decode "$FILE" --threads 1 \
                --reps 1 --warmup 0 --variants seq-all,load-all
            taskset -c "$(cpus 1)" Rscript lasr/decode.R "$RLIB" "$FILE" 1 1 0 \
                read,stream
            if [ -n "${LASZIP:-}" ]; then
                taskset -c "$(cpus 1)" /usr/bin/time \
                    -f "RESULT laszip-dry threads=1 median_s=%e user_s=%U sys_s=%S" \
                    "$LASZIP" -i "$FILE" -dry 2>&1
            fi
        } | grep RESULT | sed "s/^/ROUND $i /" | tee -a "$pairs"
        i=$((i + 1))
    done
    for pair in decode-load-all:lasr-read decode-seq-all:lasr-stream \
        decode-seq-all:laszip-dry; do
        for kind in wall cpu; do
            awk -v pair="$pair" -v kind="$kind" '
                { v = ""; u = 0
                  for (k = 5; k <= NF; k++) {
                      split($k, kv, "=")
                      if (kind == "wall" && kv[1] == "median_s") v = kv[2]
                      if (kind == "cpu" && kv[1] == "cpu_s") v = kv[2]
                      if (kind == "cpu" && (kv[1] == "user_s" || kv[1] == "sys_s"))
                          u += kv[2]
                  }
                  if (v == "") v = u
                  t[$2, $4] = v }
                END { split(pair, p, ":")
                      for (r = 1; (r, p[1]) in t; r++)
                          if ((r, p[2]) in t) print t[r, p[2]] / t[r, p[1]] }' \
                "$pairs" | sort -n | awk -v pair="$pair" -v kind="$kind" '
                { a[NR] = $1 }
                END { if (NR) printf "PAIRED %s %s speed_ratio median=%.3f min=%.3f max=%.3f n=%d\n",
                          pair, kind, (NR % 2) ? a[(NR + 1) / 2] : (a[NR / 2] + a[NR / 2 + 1]) / 2,
                          a[1], a[NR], NR }'
        done
    done
    rm -f "$pairs"

    # P0-4 references: link-time optimisation, LAStools.
    header 1 "P0-4 laz, release-lto profile"
    taskset -c "$(cpus 1)" target/release-lto/decode "$FILE" --threads 1 \
        --reps "$REPS" --variants seq-all,chunks-all,load-all
    if [ -n "${LASZIP:-}" ]; then
        header 1 "P0-4 LAStools laszip -dry"
        i=0
        while [ "$i" -lt "$REPS" ]; do
            taskset -c "$(cpus 1)" /usr/bin/time -f "TIME wall=%e user=%U sys=%S" \
                "$LASZIP" -i "$FILE" -dry 2>&1 | tail -n 2
            i=$((i + 1))
        done
    fi
}

# P0-4: the two ways of decoding one chunk, interleaved: through
# laz::par_decompress_selective on a table of one chunk, and through the
# public record decompressor of laz, on a pool and in a plain loop.
chunkapi() {
    header 1 "P0-4 single-chunk decoders"
    taskset -c "$(cpus 1)" target/release/decode "$FILE" --threads 1 \
        --reps "$REPS" --variants \
        chunks-all,direct-all,directloop-all,chunks-zc,direct-zc,directloop-zc
    header 16 "P0-4 single-chunk decoders"
    taskset -c "$(cpus 16)" target/release/decode "$FILE" --threads 16 \
        --reps "$REPS" --variants chunks-all,direct-all,chunks-zc,direct-zc
}

# P0-5: column layout, with both builds, three times over, since the
# ratios of the kernels are close to the threshold of the rule.
p05() {
    for round in 1 2 3; do
        for t in 1 16; do
            for build in release x86-64-v3/release; do
                header "$t" "P0-5 round $round, target/$build"
                taskset -c "$(cpus "$t")" "target/$build/layout" "$FILE" \
                    --threads "$t" --reps "$REPS"
            done
        done
    done
}

for part in ${PARTS:-p04 chunkapi p05}; do
    "$part"
done
