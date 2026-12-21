#!/usr/bin/env bash
# Runs the measurements of P0-4 and P0-5 recorded in docs/benchmarks.md and
# prints their raw results; spikes/tables.py computes the tables from them.
#
#   spikes/run.sh FILE RLIB LASTOOLS [REPS] > spikes/results/NAME.log 2>&1
#
# FILE is the LAZ file, best on a memory file system; RLIB the private R
# library holding lasR built at the reference commit; LASTOOLS the directory
# of the LAStools binaries laszip64 and las2las64; all three as absolute
# paths, since the script works in its own directory. The
# reference records are written next to FILE, with the extension .las. REPS
# rounds (default 7) follow the untimed runs. PARTS selects the parts to run,
# "setup checks p04 chunkapi p05" by default; setup is needed by the others.
# The part p04lasr, not run by default, runs the lasR series of p04 and its
# paired rounds only: with RLIB the library of another lasR commit, it
# measures lasR again without the other series.
#
# The CPU sets are those of the development machine, an i9-14900K on which
# logical CPUs 0 to 15 are the performance cores (two per core) and 4 and 5
# are offline: see docs/benchmarks.md before using them elsewhere.
#
# Times are written in UTC and the load from /proc/loadavg; paths under
# $LASR_RS_DATA are printed as such. The committed log of the first run was
# made before this and cleaned afterwards by spikes/scrub_logs.py.
set -euo pipefail

FILE=$1
RLIB=$2
LASTOOLS=$3
REPS=${4:-7}
REFERENCE=${FILE%.laz}.las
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
    echo "== $2 threads=$1 cpus=$(cpus "$1") at $(date -u -Is)"
    echo "   load average: $(cut -d' ' -f1-3 /proc/loadavg | sed 's/ /, /g')"
    echo "   busy before: $load"
}

# A path with the data directory written as $LASR_RS_DATA.
shown() {
    if [ -n "${LASR_RS_DATA:-}" ]; then
        echo "${1/#$LASR_RS_DATA/\$LASR_RS_DATA}"
    else
        echo "$1"
    fi
}

decode() {
    t=$1
    shift
    taskset -c "$(cpus "$t")" target/release/decode "$FILE" \
        --reference "$REFERENCE" --threads "$t" "$@"
}

lasr() {
    taskset -c "$(cpus "$1")" Rscript lasr/decode.R "$RLIB" "$FILE" "$@" 2>&1
}

# LAStools reading every point of the file on CPU 0. median_s is laszip's
# own time of its read loop; process_s, user_s and sys_s are those of the
# whole process (start, opening the file and exit included).
laszip_dry() {
    out=$(taskset -c "$(cpus 1)" /usr/bin/time -f "TIME %e %U %S" \
        "$LASTOOLS/laszip64" -i "$FILE" -dry 2>&1)
    needed=$(sed -n 's/^needed \([0-9.e+-]*\) secs.*/\1/p' <<< "$out")
    read -r _ wall user sys <<< "$(grep '^TIME' <<< "$out")"
    echo "RESULT laszip-dry threads=1 median_s=$needed process_s=$wall" \
        "user_s=$user sys_s=$sys"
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
    echo "LASR $(Rscript -e "cat(as.character(packageVersion('lasR', lib.loc = '$RLIB')))") in $(shown "$RLIB")"
    echo "LASTOOLS $("$LASTOOLS/laszip64" -version 2>&1 | head -n 1)"
    echo "DATA $(sha256sum "$FILE")"
    cargo build --release --quiet
    cargo build --profile release-lto --quiet
    RUSTFLAGS="-C target-cpu=x86-64-v3" \
        cargo build --release --quiet --target-dir target/x86-64-v3
    "$LASTOOLS/las2las64" -i "$FILE" -o "$REFERENCE"
    echo "REFERENCE $REFERENCE written by las2las64"
}

checks() {
    header 16 "checks"
    # The decoder that does nothing must be stopped by the check of its
    # records, not by anything else.
    out=$(decode 16 --reps 1 --warmup 0 --variants noop-all 2>&1 || true)
    if grep -q "noop-all: wrong records" <<< "$out"; then
        echo "SELFTEST a decoder that does nothing is stopped by the checks"
    else
        echo "SELFTEST the decoder that does nothing was not stopped by the checks"
        exit 1
    fi
    taskset -c "$(cpus 4)" Rscript lasr/check.R "$RLIB" "$FILE" 2>&1
    echo "PDAL $(pdal --version 2>&1 | grep -m1 pdal)"
    echo "PDAL-STATS-BEGIN"
    pdal info --stats "$FILE"
    echo "PDAL-STATS-END"
}

# One thread, paired: each round runs laz, lasR and LAStools one after the
# other, without untimed runs on the file, so that each round gives the
# speed ratios under the same load.
p04paired() {
    header 1 "P0-4 paired rounds"
    i=1
    while [ "$i" -le "$REPS" ]; do
        {
            decode 1 --reps 1 --warmup 0 --variants seq-all,load-all
            lasr 1 1 0 read,stream
            laszip_dry
        } | grep RESULT | sed "s/^/ROUND $i /"
        i=$((i + 1))
    done
}

# The lasR series of p04 and the paired rounds, without the laz series.
p04lasr() {
    for t in 1 4 8 16; do
        header "$t" "P0-4 lasR"
        lasr "$t" "$REPS"
    done
    p04paired
}

p04() {
    # Decoding, laz and lasR on the same CPU sets.
    for t in 1 4 8 16; do
        header "$t" "P0-4 laz"
        decode "$t" --reps "$REPS"
        header "$t" "P0-4 lasR"
        lasr "$t" "$REPS"
    done
    header 14 "P0-4 laz, one thread per online CPU"
    decode 14 --reps "$REPS" --variants chunks-all,chunks-zc,load-all,load-zc

    p04paired

    # References: link-time optimisation, LAStools.
    header 1 "P0-4 laz, release-lto profile"
    taskset -c "$(cpus 1)" target/release-lto/decode "$FILE" \
        --reference "$REFERENCE" --threads 1 --reps "$REPS" \
        --variants seq-all,chunks-all,load-all
    header 1 "P0-4 LAStools laszip -dry"
    i=0
    while [ "$i" -lt "$REPS" ]; do
        laszip_dry
        i=$((i + 1))
    done
}

# The two ways of decoding one chunk, interleaved: through
# laz::par_decompress_selective on a table of one chunk, and through the
# public record decompressor of laz, on a pool and in a plain loop.
chunkapi() {
    header 1 "P0-4 single-chunk decoders"
    decode 1 --reps "$REPS" --variants \
        chunks-all,direct-all,directloop-all,chunks-zc,direct-zc,directloop-zc
    header 16 "P0-4 single-chunk decoders"
    decode 16 --reps "$REPS" --variants chunks-all,direct-all,chunks-zc,direct-zc
}

# Column layout, with both builds, three times over, since the ratios of the
# kernels are close to the threshold of the rule.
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

for part in ${PARTS:-setup checks p04 chunkapi p05}; do
    "$part"
done
echo "== done at $(date -u -Is)"
