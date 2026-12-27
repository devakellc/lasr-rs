#!/usr/bin/env bash
# Measures the readers of lasrust-io beside lasR, for QR-1 and QR-2 (plan P1-11),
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
# With LASR_IMAGE, a Docker image such as that of tools/reference, R and las2las
# run in it, and RLIB and LASTOOLS are paths in it: /opt/lasr/rlib and
# /usr/local/bin. The container has no limit of CPU or memory, and FILE is the
# file of the host. The script must then be able to run docker.
#
# It measures what P0-4, P0-7 and P1-0 measured (docs/benchmarks.md): the same
# lasR program (spikes/lasr/decode.R), CPU sets, untimed runs and rounds.
# PARTS selects the parts to run, "setup selftest checks series paired
# batches" by default:
#
# - setup: the versions, the builds, the reference records;
# - selftest: a reader that reads nothing must be stopped by the checks;
# - checks: lasR gives as many points as the file has, and prints its sums and
#   classes (spikes/lasr/check.R); not timed;
# - series: the readers, then lasR, REPS rounds in one process, for each number
#   of threads: the rates, and the ratio of QR-2 from the rounds of the readers;
# - paired: REPS rounds, each a process of the readers that opens and loads the
#   file, one that loads it from memory and one of lasR, one after the other,
#   for the same threads: the ratio of QR-1. Where a core is left for it, from 4
#   threads on, lasR runs once more with a CPU more than it has workers, for its
#   main thread, which stores the points beside them;
# - batches: the reference, an uncompressed file, by sizes of batch, for the
#   threads of BATCH_THREADS, "1 16" by default (the plan's note on EN-40);
# - decoder: rounds that pair the readers with the decoder of phase 0
#   (spikes/src/bin/decode.rs), which reads point format 6 only; not run by
#   default;
# - sets: only prints the CPUs that each number of threads gets;
# - order: only prints the order of the CPUs, and which of them share a cache.
#
# THREADS, by default 1, 4, 8, 16, the number of cores and that of logical CPUs.
# N threads run on N CPUs, the first of an order made from what the system says
# of the machine: one CPU of each core, then the second ones; of a processor
# with two kinds of cores, the performance cores alone; of one whose cores are in
# groups with a cache each, the group with the largest cache first. On the i9-14900K of
# phase 0 (logical CPUs 0 to 15 are the performance cores, 4 and 5 are offline) that
# gives the sets of P0-4, and 7 and 14 threads beside 1, 4, 8 and 16. lasR runs
# no more workers than it has CPUs. CPUS, a list for taskset, replaces every set:
# for a trial.
#
# A line WATCH after each series, and in a round after each process, says what
# else the machine did meanwhile; readers.py leaves out what was disturbed.
set -euo pipefail

if [ $# -lt 3 ]; then
    sed -n '2,/^set -/{/^#/p}' "$0" >&2
    exit 2
fi
FILE=$1
RLIB=$2
LASTOOLS=$3
REPS=${4:-7}
REFERENCE=${FILE%.laz}.las
IMAGE=${LASR_IMAGE:-}
DEVICES=${DEVICES:-/sys/devices} # another tree, to try the sets of a machine
cd "$(dirname "$0")/../.."
READERS=${CARGO_TARGET_DIR:-target}/release/examples/readers
STATE=$(mktemp -d)
LIMIT=${LIMIT:-3300} # seconds after which a process hangs, and is ended
SAMPLER=
trap '[ -z "$SAMPLER" ] || kill "$SAMPLER" 2> /dev/null || true; rm -r "$STATE"' EXIT
# After Ctrl-C it does not go on. `timeout --foreground` lets the signal reach what it runs.
trap 'trap "" INT; [ ! -f "$STATE/left" ] || cat "$STATE/left" >&2; echo "stopped by hand: this log ends here; to begin again, take another" >&2; exit 130' INT

# The CPUs of a list such as 0-2,6, one a line.
expand() {
    tr , '\n' <<< "$1" |
        awk -F- 'NF { for (i = $1; i <= $NF; i++) print i }'
}

# The online CPUs in the order in which they are used, one a line: the thread
# of its core, the CPU, the first CPU of those that share its largest cache, and
# the size of that cache in KiB, 0 where the system does not say. Of several such
# groups the one with the largest cache comes first, so that a few threads share
# one cache on every machine.
topology() {
    fast=$(cat "$DEVICES/cpu_core/cpus" 2> /dev/null || true)
    for dir in "$DEVICES"/system/cpu/cpu[0-9]*; do
        siblings=$(cat "$dir/topology/thread_siblings_list" 2> /dev/null) || continue
        cpu=${dir##*/cpu}
        if [ -n "$fast" ] && ! expand "$fast" | grep -qx "$cpu"; then
            continue
        fi
        node=$(basename "$(echo "$dir"/node[0-9]*)")
        [[ $node == node[0-9]* && $node != *"*"* ]] || node=node0
        shared=$(cat "$dir/cache/index3/shared_cpu_list" 2> /dev/null || echo 0)
        size=$(cat "$dir/cache/index3/size" 2> /dev/null || echo 0K)
        echo "$(expand "$siblings" | awk -v c="$cpu" '$1 < c' | wc -l) ${node#node}" \
            "${size%K} $(expand "$shared" | head -n 1) $cpu"
    done | sort -k1,1n -k2,2n -k3,3nr -k4,4n -k5,5n | awk '{ print $1, $5, $4, $3 }'
}
TOPOLOGY=$(topology)
LOGICAL=$(wc -l <<< "$TOPOLOGY")
CORES=$(grep -c '^0 ' <<< "$TOPOLOGY")
THREADS=${THREADS:-$(printf '%s\n' 1 4 8 16 "$CORES" "$LOGICAL" | sort -nu | xargs)}
BATCH_THREADS=${BATCH_THREADS:-1 16}

cpus() {
    if [ -n "${CPUS:-}" ]; then
        echo "$CPUS"
        return
    fi
    awk -v n="$1" 'NR <= n { print $2 }' <<< "$TOPOLOGY" | sort -n | paste -sd,
}

sets() {
    for t in $THREADS; do echo "threads=$t cpus=$(cpus "$t")"; done
}

# What tools/bench/machine.py reads: the CPUs that are used, and their groups.
order() {
    echo "cores=$CORES logical=$LOGICAL order=$(awk '{ print $2 }' <<< "$TOPOLOGY" | paste -sd,)"
    awk '{ of[$3] = of[$3] (of[$3] == "" ? "" : ",") $2; size[$3] = $4 }
        !($3 in seen) { seen[$3] = 1; first[++n] = $3 }
        END { for (i = 1; i <= n; i++) print "group cache_kib=" size[first[i]] " cpus=" of[first[i]] }' <<< "$TOPOLOGY"
}

# The CPUs that share a core with one of a list, itself among them.
with_siblings() {
    for cpu in $(expand "$1"); do
        expand "$(cat "$DEVICES/system/cpu/cpu$cpu/topology/thread_siblings_list")"
    done | sort -nu | xargs
}

cpu_times() { grep '^cpu[0-9]' /proc/stat; }

# The time, the load average and, over one second before a series, the busy
# share of the CPUs it uses and of those on the same cores, and how many of the
# others were busy.
header() {
    a=$(cpu_times)
    sleep 1
    b=$(cpu_times)
    busy=$(printf '%s\n%s\n' "$a" "$b" |
        awk -v used=" $(with_siblings "$(cpus "$1")") " '
            { c = substr($1, 4) + 0
              busy = $2 + $3 + $4 + $7 + $8 + $9; total = busy + $5 + $6
              if (!(c in t0)) { b0[c] = busy; t0[c] = total; next }
              share = (busy - b0[c]) / (total - t0[c] + 1e-9)
              if (index(used, " " c " ")) printf "%d:%.0f%% ", c, 100 * share
              else others += share }
            END { printf "others: %.2f CPUs", others }')
    echo "== $2 threads=$1 cpus=$(cpus "$1") at $(date -u -Is)"
    echo "   load average: $(cut -d' ' -f1-3 /proc/loadavg | sed 's/ /, /g')"
    echo "   busy before: $busy"
}

# The CPU seconds of the processes that this script started and that ended, and
# of its containers, which are not its children.
own() {
    awk -v hz="$(getconf CLK_TCK)" -v containers="$(cat "$STATE"/container 2> /dev/null)" '
        { sub(/.*\) /, ""); seconds = ($14 + $15) / hz }
        END { n = split(containers, usec, "\n")
              for (i = 1; i <= n; i++) seconds += usec[i] / 1e6
              print seconds }' "/proc/$$/stat"
}

# What the machine does from watch to watched, for the CPUs of a list. The
# frequency is read each second, on a CPU that is not in the list if there is
# one.
watch() {
    WATCHED=$1
    rest=$(comm -23 <(awk '{ print $2 }' <<< "$TOPOLOGY" | sort) <(expand "$1" | sort) | paste -sd,)
    (
        [ -z "$rest" ] || taskset -cp "$rest" "$BASHPID" > /dev/null
        while sleep 1; do
            awk -v used=" $(expand "$WATCHED" | xargs) " '
                /^processor/ { c = $3 }
                /^cpu MHz/ && index(used, " " c " ") { print $4 }' /proc/cpuinfo
        done
    ) > "$STATE/mhz" 2> /dev/null &
    SAMPLER=$!
    OWN=$(own)
    FROM=$(date +%s.%N)
    cpu_times > "$STATE/stat"
}

# steal_pct: the time for which the hypervisor ran something else on the CPU of
# the list where it did so most; foreign_cpus: how many CPUs of the whole
# machine were busy with what this script did not start; mhz: the median, then
# the lowest and the highest, of what the system gives as the frequency of the
# CPUs of the list: the nominal one for a CPU that was idle.
watched() {
    cpu_times >> "$STATE/stat"
    seconds=$(awk -v a="$FROM" -v b="$(date +%s.%N)" 'BEGIN { print b - a }')
    kill "$SAMPLER"
    wait "$SAMPLER" 2> /dev/null || true
    SAMPLER=
    mhz=$(sort -n "$STATE/mhz" | awk '{ v[NR] = $1 }
        END { if (NR) printf "[%.0f %.0f %.0f]", v[int((NR + 1) / 2)], v[1], v[NR]; else print "-" }')
    awk -v used=" $(expand "$WATCHED" | xargs) " -v s="$seconds" -v hz="$(getconf CLK_TCK)" \
        -v own0="$OWN" -v own1="$(own)" -v mhz="$mhz" '
        { c = $1; busy = $2 + $3 + $4 + $7 + $8
          if (!(c in b0)) { b0[c] = busy; s0[c] = $9; next }
          total += busy - b0[c]
          steal = 100 * ($9 - s0[c]) / hz / s
          if (index(used, " " substr(c, 4) " ") && steal > worst) worst = steal }
        END { printf "WATCH seconds=%.1f steal_pct=%.2f foreign_cpus=%.2f mhz=%s\n",
                  s, worst, (total / hz - (own1 - own0)) / s, mhz }' "$STATE/stat"
}

readers() {
    t=$1
    shift
    timeout --foreground -k 30 "$LIMIT" taskset -c "$(cpus "$t")" "$READERS" "$FILE" \
        --reference "$REFERENCE" --threads "$t" "$@"
}

# Ends a client of docker, and the container of that name, and no other: twice, for one
# that docker was still making. A docker that hangs does not keep the script from ending.
stop() {
    [ -z "$1" ] || kill -KILL -- "-$1" 2> /dev/null || kill -KILL "$1" 2> /dev/null || true
    for pause in 0 1; do
        sleep "$pause"
        said=$(timeout -k 5 "${RM_LIMIT:-30}" docker rm -f "$2" 2>&1) || [[ $said == *"No such container"* ]] || {
            echo "docker did not end the container $2, which may be left: docker rm -f $2" > "$STATE/left"
            return
        }
    done
}

# A command of R or of LAStools: on the host, or in a container that sees the
# directory of FILE and the program of lasR. The CPU time of a container is what
# its control group counted.
tool() {
    if [ -z "$IMAGE" ]; then
        timeout --foreground -k 30 "$LIMIT" "$@"
        return
    fi
    # The container has a name of its own, by which it is ended after Ctrl-C: docker's end
    # does not end it, and only `wait` lets the trap run at once.
    {
        name=lasrust-readers-$BASHPID-$RANDOM
        client=
        trap 'trap "" INT; stop "$client" "$name"; exit 130' INT
        timeout -k 30 $((LIMIT + 120)) docker run --rm --name "$name" --network none \
            --user "$(id -u):$(id -g)" -e HOME=/tmp -e LIMIT="$LIMIT" \
            --mount "type=bind,src=$(dirname "$FILE"),dst=$(dirname "$FILE")" \
            --mount "type=bind,src=$PWD/spikes/lasr,dst=/work/spikes/lasr,readonly" \
            "$IMAGE" bash -c '
                timeout -k 30 "$LIMIT" "$@"; status=$?; echo
                sed -n "s/^usage_usec/CONTAINER/p" /sys/fs/cgroup/cpu.stat
                exit $status' tool "$@" &
        client=$!
        status=0
        wait "$client" || status=$?
        exit "$status"
    } |
        awk -v state="$STATE/container" '
            /^CONTAINER / { print $2 >> state } /^CONTAINER |^$/ { next }
            { print; fflush() }'
}

# lasR colours its warnings, and what ends the colour starts the next line, a
# line of results at 16 threads: the colours are taken out.
lasr_on() {
    set=$1
    shift
    tool taskset -c "$set" Rscript spikes/lasr/decode.R "$RLIB" "$FILE" "$@" 2>&1 |
        sed 's/\x1b\[[0-9;]*m//g'
}
lasr() { lasr_on "$(cpus "$1")" "$@"; }

# lasR with a CPU more than workers, under a name of its own.
lasr_spare() {
    lasr_on "$(cpus $(($1 + 1)))" "$@" | sed 's/^RESULT lasr-/RESULT lasr-spare-/'
}

setup() {
    echo "== setup at $(date -u -Is)"
    echo "COMMIT $(git rev-parse HEAD) dirty=$(git status --porcelain | wc -l)"
    echo "CPU $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2)" \
        "online=$(cat /sys/devices/system/cpu/online)"
    echo "MACHINE $(cat /sys/devices/virtual/dmi/id/product_name 2> /dev/null)" \
        "virtualization=$(systemd-detect-virt || true)" \
        "cores=$CORES logical=$LOGICAL nodes=$(find /sys/devices/system/node -name 'node[0-9]*' | wc -l)" \
        "frequency=$(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor 2> /dev/null || echo unreadable)" \
        "steal_s_since_boot=$(awk -v hz="$(getconf CLK_TCK)" '/^cpu / { print $9 / hz }' /proc/stat)"
    echo "ORDER $(awk '{ print $2 }' <<< "$TOPOLOGY" | paste -sd,)"
    order | grep '^group' | sed 's/^group/GROUP/'
    echo "SYSTEM $(uname -sr) memory_kb=$(awk '/MemTotal/ {print $2}' /proc/meminfo)"
    echo "RUST $(rustc -V)"
    echo "LAZ $(grep -A1 'name = "laz"' Cargo.lock | tail -n 1)"
    [ -z "$IMAGE" ] || echo "IMAGE $IMAGE $(docker image inspect -f '{{.Id}}' "$IMAGE")"
    echo "R $(tool Rscript -e 'cat(R.version.string)')"
    echo "LASR $(tool Rscript -e "cat(as.character(packageVersion('lasR', lib.loc = '$RLIB')))") in $(basename "$RLIB")"
    echo "DATA $(sha256sum "$FILE" | cut -d' ' -f1) $(basename "$FILE")"
    cargo build --release --quiet -p lasrust-io --example readers
    las2las=las2las$([ -n "$IMAGE" ] || echo 64) # the image has it under another name
    tool "$LASTOOLS/$las2las" -i "$FILE" -o "$REFERENCE"
    echo "WRITTEN $(basename "$REFERENCE") by $las2las"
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

checks() {
    points=$(timeout --foreground -k 30 "$LIMIT" "$READERS" "$REFERENCE" --reps 1 --warmup 0 --variants stream-zc |
        sed -n 's/^REFERENCE .* points=\([0-9]*\) .*/\1/p')
    out=$(tool taskset -c "$(cpus 4)" Rscript spikes/lasr/check.R "$RLIB" "$FILE" 2>&1) || {
        echo "$out"
        exit 1
    }
    grep '^CHECK' <<< "$out"
    for of in "summarise npoints" "callback n"; do
        if ! grep -qE "^CHECK $of=$points( |\$)" <<< "$out"; then
            echo "CHECK failed: not the $points points of the reference: $of"
            exit 1
        fi
    done
    echo "CHECK lasR gives the $points points of the reference"
}

series() {
    for t in $THREADS; do
        header "$t" "series, readers"
        watch "$(cpus "$t")"
        readers "$t" --reps "$REPS" --variants load-all,load-zc,memory-all,memory-zc,stream-all
        watched
        header "$t" "series, lasR"
        watch "$(cpus "$t")"
        lasr "$t" "$REPS"
        watched
    done
}

# The lines of results of a command that uses the CPUs of N threads, each with
# its round before it, and what the machine did meanwhile. A command that fails,
# or that gives none, ends the script.
in_round() {
    round=$1
    watch "$(cpus "$2")"
    shift 2
    out=$("$@") || {
        echo "$out"
        exit 1
    }
    grep '^RESULT' <<< "$out" | sed "s/^/ROUND $round /"
    watched
}

# Each process without untimed runs on the file, as in P0-4.
paired() {
    for t in $THREADS; do
        header "$t" "paired rounds"
        for ((i = 1; i <= REPS; i++)); do
            in_round "$i" "$t" readers "$t" --reps 1 --warmup 0 --variants load-all,stream-all
            in_round "$i" "$t" readers "$t" --reps 1 --warmup 0 --variants memory-all
            in_round "$i" "$t" lasr "$t" 1 0 read,stream
            if [ "$t" -ge 4 ] && [ "$t" -lt "$CORES" ] && [ -z "${CPUS:-}" ]; then
                in_round "$i" $((t + 1)) lasr_spare "$t" 1 0 read
            fi
        done
    done
}

batches() {
    for t in $BATCH_THREADS; do
        header "$t" "sizes of batch, uncompressed"
        watch "$(cpus "$t")"
        for batch in 4096 16384 65536 262144 1048576; do
            timeout --foreground -k 30 "$LIMIT" taskset -c "$(cpus "$t")" "$READERS" "$REFERENCE" --threads "$t" \
                --reps "$REPS" --batch "$batch" --variants stream-all,stream-zc
        done
        watched
    done
}

decoder() {
    cargo build --release --quiet --manifest-path spikes/Cargo.toml
    for t in $THREADS; do
        header "$t" "paired with the decoder of phase 0"
        for ((i = 1; i <= REPS; i++)); do
            in_round "$i" "$t" readers "$t" --reps 1 --warmup 0 --variants memory-all,memory-zc
            in_round "$i" "$t" timeout --foreground -k 30 "$LIMIT" taskset -c "$(cpus "$t")" "${CARGO_TARGET_DIR:-spikes/target}/release/decode" "$FILE" \
                --reference "$REFERENCE" --threads "$t" --reps 1 --warmup 0 \
                --variants load-all,load-zc
        done
    done
}

for part in ${PARTS:-setup selftest checks series paired batches}; do
    "$part"
done
echo "== done at $(date -u -Is)"
